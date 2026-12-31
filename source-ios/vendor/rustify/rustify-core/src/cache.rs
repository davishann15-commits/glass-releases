//! On-disk cache for decrypted Ogg audio files.

use crate::error::SpotifyError;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

const DEFAULT_MAX_BYTES: u64 = 512 * 1024 * 1024;
/// Unfinished files that were not written to for this long belong to a download
/// that was cut off by a crash or a kill.
const STALE_TMP: Duration = Duration::from_secs(60 * 60);

#[derive(Clone, Debug)]
pub struct AudioCache {
    dir: PathBuf,
    max_bytes: u64,
}

impl AudioCache {
    /// Default cache directory: `%LOCALAPPDATA%\rustify\cache\audio`
    /// (or `$RUSTIFY_CACHE/audio` when set).
    pub fn default_dir() -> Self {
        let base = if let Ok(p) = std::env::var("RUSTIFY_CACHE") {
            PathBuf::from(p)
        } else {
            crate::user_data::data_dir().join("cache")
        };
        Self {
            dir: base.join("audio"),
            max_bytes: DEFAULT_MAX_BYTES,
        }
    }

    pub fn new(dir: impl Into<PathBuf>, max_bytes: u64) -> Self {
        Self {
            dir: dir.into(),
            max_bytes,
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// How loud the songs in here are, and others that were played.
    pub fn levels(&self) -> std::sync::Arc<crate::loudness::Levels> {
        crate::loudness::Levels::of(&self.dir)
    }

    pub fn max_bytes(&self) -> u64 {
        self.max_bytes
    }

    fn sanitize(uri: &str) -> String {
        let raw = uri.strip_prefix("spotify:track:").unwrap_or(uri);
        let clean: String = raw
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
            .collect();
        clean
    }

    fn key_for(uri: &str, tag: &str) -> String {
        format!("{}.{}", Self::sanitize(uri), tag)
    }

    fn key(uri: &str) -> String {
        Self::key_for(uri, crate::spclient::audio_quality().cache_tag())
    }

    /// Stable key for pinned audio, independent of the streaming quality setting.
    pub fn pin_key(uri: &str) -> String {
        Self::sanitize(uri)
    }

    fn data_path(&self, uri: &str) -> PathBuf {
        self.data_path_for(&Self::key(uri))
    }

    fn format_path(&self, uri: &str) -> PathBuf {
        self.format_path_for(&Self::key(uri))
    }

    fn data_path_for(&self, key: &str) -> PathBuf {
        self.dir.join(format!("{key}.ogg"))
    }

    fn format_path_for(&self, key: &str) -> PathBuf {
        self.dir.join(format!("{key}.fmt"))
    }

    pub fn pinned_dir(&self) -> PathBuf {
        self.dir.join("pinned")
    }

    fn pinned_data_path(&self, uri: &str) -> PathBuf {
        self.pinned_dir()
            .join(format!("{}.ogg", Self::pin_key(uri)))
    }

    fn pinned_format_path(&self, uri: &str) -> PathBuf {
        self.pinned_dir()
            .join(format!("{}.fmt", Self::pin_key(uri)))
    }

    fn read_entry(data_path: &Path, format_path: &Path) -> Option<(u32, fs::File)> {
        let file = fs::File::open(data_path).ok()?;
        if file.metadata().ok()?.len() < 64 {
            return None;
        }
        let format = fs::read_to_string(format_path)
            .ok()
            .and_then(|s| s.trim().parse::<u32>().ok())
            .unwrap_or(1);
        Some((format, file))
    }

    /// Keep a handle to the same file even if the cache is pruned during playback.
    /// Pinned downloads take priority and live outside the streaming cache limit.
    pub fn open(&self, uri: &str) -> Option<(u32, fs::File)> {
        Self::read_entry(&self.pinned_data_path(uri), &self.pinned_format_path(uri))
            .or_else(|| Self::read_entry(&self.data_path(uri), &self.format_path(uri)))
    }

    pub fn get(&self, uri: &str) -> Option<(u32, Vec<u8>)> {
        Self::read_audio(self.open(uri)?)
    }

    /// A download can request a different quality than the one used for playback.
    pub fn get_for_download(&self, uri: &str, quality: crate::spclient::AudioQuality) -> Option<(u32, Vec<u8>)> {
        let key = Self::key_for(uri, quality.cache_tag());
        let entry = Self::read_entry(&self.data_path_for(&key), &self.format_path_for(&key))
            .or_else(|| Self::read_entry(&self.pinned_data_path(uri), &self.pinned_format_path(uri)))?;
        Self::read_audio(entry)
    }

    fn read_audio((format, mut file): (u32, fs::File)) -> Option<(u32, Vec<u8>)> {
        use std::io::Read;
        let mut data = Vec::new();
        file.read_to_end(&mut data).ok()?;
        Some((format, data))
    }

    /// Writes the decrypted file atomically and prunes old entries above the
    /// configured cache limit.
    pub fn put(&self, uri: &str, format: u32, data: &[u8]) -> Result<(), SpotifyError> {
        if data.len() < 64 {
            return Ok(());
        }
        let entry = self.begin(uri, format)?;
        std::io::Write::write_all(&mut &entry.file, data)?;
        entry.commit()
    }

    /// Starts an entry that is filled while it is being played. It only shows
    /// up in the cache after [`CacheEntry::commit`].
    pub fn begin(&self, uri: &str, format: u32) -> Result<CacheEntry, SpotifyError> {
        self.begin_tagged(uri, format, crate::spclient::audio_quality().cache_tag())
    }

    /// Like [`Self::begin`], under the quality the stream was chosen for, so a
    /// change of setting while it downloads cannot file it under the new one.
    pub fn begin_tagged(&self, uri: &str, format: u32, tag: &str) -> Result<CacheEntry, SpotifyError> {
        static SERIAL: AtomicU64 = AtomicU64::new(0);
        fs::create_dir_all(&self.dir)?;
        let key = Self::key_for(uri, tag);
        let data = self.data_path_for(&key);
        let serial = SERIAL.fetch_add(1, Ordering::Relaxed);
        let tmp = data.with_extension(format!("{}-{serial}.tmp", std::process::id()));
        let file = fs::File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&tmp)?;
        Ok(CacheEntry {
            cache: self.clone(),
            file,
            tmp,
            data,
            info: self.format_path_for(&key),
            format,
        })
    }

    /// Marks an entry as just used, so pruning drops the ones that were not
    /// played for the longest time first. Pinned copies are never pruned.
    pub fn touch(&self, uri: &str) {
        if let Ok(file) = fs::File::options().append(true).open(self.data_path(uri)) {
            let _ = file.set_modified(SystemTime::now());
        }
    }

    pub fn remove(&self, uri: &str) {
        let _ = fs::remove_file(self.data_path(uri));
        let _ = fs::remove_file(self.format_path(uri));
    }

    pub fn is_pinned(&self, uri: &str) -> bool {
        fs::metadata(self.pinned_data_path(uri))
            .is_ok_and(|m| m.is_file() && m.len() >= 64)
    }

    /// Writes decrypted audio into the pinned store. Pinned files are never
    /// pruned by the cache limit or cache clearing.
    pub fn put_pinned(&self, uri: &str, format: u32, data: &[u8]) -> Result<(), SpotifyError> {
        if data.len() < 64 {
            return Err(SpotifyError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "audio download is too small",
            )));
        }
        let dir = self.pinned_dir();
        fs::create_dir_all(&dir)?;
        let data_path = self.pinned_data_path(uri);
        let fmt_path = self.pinned_format_path(uri);
        let tmp = data_path.with_extension("ogg.tmp");
        let fmt_tmp = fmt_path.with_extension("fmt.tmp");
        let previous = match fs::read(&fmt_path) {
            Ok(bytes) => Some(bytes),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        let write = || -> Result<(), SpotifyError> {
            fs::write(&tmp, data)?;
            fs::write(&fmt_tmp, format.to_string())?;
            fs::rename(&fmt_tmp, &fmt_path)?;
            // Keep the old audio in place until both writes have succeeded.
            if let Err(e) = fs::rename(&tmp, &data_path) {
                if let Some(bytes) = previous {
                    fs::write(&fmt_tmp, bytes)?;
                    fs::rename(&fmt_tmp, &fmt_path)?;
                } else {
                    fs::remove_file(&fmt_path)?;
                }
                return Err(e.into());
            }
            Ok(())
        };
        if let Err(e) = write() {
            let _ = fs::remove_file(&tmp);
            let _ = fs::remove_file(&fmt_tmp);
            return Err(e);
        }
        Ok(())
    }

    pub fn remove_pin(&self, uri: &str) {
        let _ = fs::remove_file(self.pinned_data_path(uri));
        let _ = fs::remove_file(self.pinned_format_path(uri));
    }

    /// Removes pinned entries whose stable key is not in `keep`.
    pub fn remove_pins_not_in(&self, keep: &std::collections::HashSet<String>) -> usize {
        let dir = self.pinned_dir();
        let Ok(read) = fs::read_dir(&dir) else {
            return 0;
        };
        let mut removed = 0;
        for entry in read.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("ogg") {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            if keep.contains(stem) {
                continue;
            }
            if fs::remove_file(&path).is_ok() {
                removed += 1;
                let _ = fs::remove_file(path.with_extension("fmt"));
            }
        }
        removed
    }

    fn prune(&self) {
        let mut entries: Vec<(SystemTime, u64, PathBuf)> = Vec::new();
        let Ok(read) = fs::read_dir(&self.dir) else {
            return;
        };
        let mut total = 0u64;
        for entry in read.flatten() {
            let path = entry.path();
            let kind = path.extension().and_then(|e| e.to_str());
            if !matches!(kind, Some("ogg" | "tmp")) {
                continue;
            }
            let Ok(meta) = entry.metadata() else { continue };
            let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            if kind == Some("tmp") {
                if modified.elapsed().is_ok_and(|age| age > STALE_TMP) {
                    let _ = fs::remove_file(&path);
                }
                continue;
            }
            total = total.saturating_add(meta.len());
            entries.push((modified, meta.len(), path));
        }
        if total <= self.max_bytes {
            return;
        }
        entries.sort_by_key(|(t, _, _)| *t);
        for (_, len, path) in entries {
            if total <= self.max_bytes {
                break;
            }
            if fs::remove_file(&path).is_ok() {
                total = total.saturating_sub(len);
                let fmt = path.with_extension("fmt");
                let _ = fs::remove_file(fmt);
            }
        }
    }
}

/// A cache file being written. Dropping it without a commit deletes it.
pub struct CacheEntry {
    cache: AudioCache,
    file: fs::File,
    tmp: PathBuf,
    data: PathBuf,
    info: PathBuf,
    format: u32,
}

impl CacheEntry {
    /// Another handle to the unfinished file. It stays valid after the commit.
    pub fn file(&self) -> std::io::Result<fs::File> {
        self.file.try_clone()
    }

    pub fn commit(self) -> Result<(), SpotifyError> {
        // The format goes first: a crash in between leaves a harmless note, not
        // audio labelled with the wrong format.
        let info = self.tmp.with_extension("fmt.tmp");
        fs::write(&info, self.format.to_string())?;
        fs::rename(&info, &self.info)?;
        fs::rename(&self.tmp, &self.data)?;
        self.cache.prune();
        Ok(())
    }
}

impl Drop for CacheEntry {
    fn drop(&mut self) {
        // Already renamed after a commit, and the name is never reused.
        let _ = fs::remove_file(&self.tmp);
    }
}

#[allow(dead_code)]
pub fn cache_age(path: &Path) -> Option<Duration> {
    let modified = fs::metadata(path).ok()?.modified().ok()?;
    modified.elapsed().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_prune() {
        let dir = std::env::temp_dir().join(format!(
            "rustify-cache-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let cache = AudioCache::new(&dir, 1024);
        let uri = "spotify:track:abc123";
        let data = vec![7u8; 512];
        cache.put(uri, 1, &data).unwrap();
        assert_eq!(cache.get(uri).map(|(f, d)| (f, d.len())), Some((1, 512)));
        let (_, mut reader) = cache.open(uri).unwrap();
        cache.remove(uri);
        assert!(cache.open(uri).is_none());
        let mut read = Vec::new();
        std::io::Read::read_to_end(&mut reader, &mut read).unwrap();
        assert_eq!(read, data);
        drop(reader);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pinned_audio_survives_prune_and_unpin() {
        let dir = std::env::temp_dir().join(format!(
            "rustify-cache-pin-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let cache = AudioCache::new(&dir, 256);
        let uri = "spotify:track:pinned";
        let data = vec![9u8; 700];
        cache.put_pinned(uri, 2, &data).unwrap();
        assert!(cache.is_pinned(uri));
        assert_eq!(cache.get(uri).map(|(f, d)| (f, d.len())), Some((2, 700)));
        // Fill and prune the ordinary cache well past its byte limit.
        for i in 0..8 {
            let other = format!("spotify:track:fill{i}");
            cache.put(&other, 1, &vec![3u8; 600]).unwrap();
            let _ = cache.open(&other);
        }
        assert!(cache.is_pinned(uri));
        assert_eq!(cache.get(uri).map(|(f, d)| (f, d.len())), Some((2, 700)));
        // Removing the regular cache name must not touch the pinned copy.
        cache.remove(uri);
        assert!(cache.open(uri).is_some());
        cache.remove_pin(uri);
        assert!(!cache.is_pinned(uri));
        assert!(cache.open(uri).is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_pin_replacement_keeps_the_old_audio_and_format() {
        let cache = temp_cache("pin-replacement", 1024);
        let uri = "spotify:track:example";
        cache.put_pinned(uri, 1, &[1; 100]).unwrap();
        for path in [cache.pinned_data_path(uri).with_extension("ogg.tmp"),
                     cache.pinned_format_path(uri).with_extension("fmt.tmp")] {
            fs::create_dir(&path).unwrap();
            assert!(cache.put_pinned(uri, 2, &[2; 100]).is_err());
            assert_eq!(cache.get(uri), Some((1, vec![1; 100])));
            fs::remove_dir(path).unwrap();
        }
        let _ = fs::remove_dir_all(cache.dir());
    }

    #[test]
    fn pin_cleanup_keeps_referenced_files() {
        let dir = std::env::temp_dir().join(format!(
            "rustify-cache-pin-clean-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let cache = AudioCache::new(&dir, 1024);
        let data = vec![5u8; 128];
        cache.put_pinned("spotify:track:keep", 1, &data).unwrap();
        cache.put_pinned("spotify:track:drop", 1, &data).unwrap();
        let mut keep = std::collections::HashSet::new();
        keep.insert(AudioCache::pin_key("spotify:track:keep"));
        assert_eq!(cache.remove_pins_not_in(&keep), 1);
        assert!(cache.is_pinned("spotify:track:keep"));
        assert!(!cache.is_pinned("spotify:track:drop"));
        assert!(cache.put_pinned("spotify:track:short", 1, &[0u8; 8]).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn downloads_look_up_the_requested_quality() {
        use crate::spclient::AudioQuality;
        use std::io::Write;
        let cache = temp_cache("download-quality", 1024);
        let uri = "spotify:track:example";
        for (quality, format) in [(AudioQuality::Low, 0), (AudioQuality::Lossless, 16)] {
            let entry = cache.begin_tagged(uri, format, quality.cache_tag()).unwrap();
            entry.file().unwrap().write_all(&[1; 100]).unwrap();
            entry.commit().unwrap();
        }
        assert_eq!(cache.get_for_download(uri, AudioQuality::Low).unwrap().0, 0);
        assert_eq!(cache.get_for_download(uri, AudioQuality::Lossless).unwrap().0, 16);
        assert!(cache.get_for_download(uri, AudioQuality::High).is_none());
        cache.put_pinned(uri, 1, &[2; 100]).unwrap();
        assert_eq!(cache.get_for_download(uri, AudioQuality::High).unwrap().0, 1);
        assert_eq!(cache.get_for_download(uri, AudioQuality::Lossless).unwrap().0, 16);
        let _ = fs::remove_dir_all(cache.dir());
    }

    #[test]
    fn unfinished_entries_are_hidden_until_committed() {
        let dir = std::env::temp_dir().join(format!(
            "rustify-cache-begin-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let cache = AudioCache::new(&dir, 1000);
        let entry = cache.begin("spotify:track:streamed", 22).unwrap();
        assert!(cache.open("spotify:track:streamed").is_none());
        let file = entry.file().unwrap();
        std::io::Write::write_all(&mut &file, &[5u8; 100]).unwrap();
        entry.commit().unwrap();
        assert_eq!(cache.get("spotify:track:streamed"), Some((22, vec![5u8; 100])));

        drop(cache.begin("spotify:track:abandoned", 1).unwrap());
        assert!(cache.open("spotify:track:abandoned").is_none());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
        let _ = fs::remove_dir_all(&dir);
    }

    fn temp_cache(name: &str, max_bytes: u64) -> AudioCache {
        let dir = std::env::temp_dir().join(format!("rustify-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        AudioCache::new(&dir, max_bytes)
    }

    fn age(path: &Path, secs: u64) {
        let file = fs::File::options().append(true).open(path).unwrap();
        file.set_modified(SystemTime::now() - Duration::from_secs(secs))
            .unwrap();
    }

    #[test]
    fn pruning_drops_the_least_recently_played_entry() {
        let cache = temp_cache("lru", 1000);
        for (i, uri) in ["a", "b"].into_iter().enumerate() {
            cache.put(uri, 1, &[1; 400]).unwrap();
            age(&cache.data_path(uri), 100 - i as u64 * 10);
        }
        // "a" was written first but played last.
        cache.touch("a");
        cache.put("c", 1, &[1; 400]).unwrap();
        assert!(cache.open("a").is_some() && cache.open("c").is_some());
        assert!(cache.open("b").is_none() && !cache.format_path("b").exists());
        let _ = fs::remove_dir_all(cache.dir());
    }

    #[test]
    fn unfinished_entries_stay_hidden_and_get_cleaned_up() {
        let cache = temp_cache("begin", 1000);
        let entry = cache.begin("a", 22).unwrap();
        assert!(cache.open("a").is_none());
        let file = entry.file().unwrap();
        std::io::Write::write_all(&mut &file, &[5; 100]).unwrap();
        entry.commit().unwrap();
        assert_eq!(cache.get("a"), Some((22, vec![5; 100])));

        // An abandoned download leaves nothing, a killed one is removed later.
        drop(cache.begin("b", 1).unwrap());
        let old = cache.dir().join("killed.auto.1-1.tmp");
        let new = cache.dir().join("active.auto.1-2.tmp");
        fs::write(&old, [0; 5]).unwrap();
        fs::write(&new, [0; 5]).unwrap();
        age(&old, 2 * 60 * 60);
        cache.put("c", 1, &[1; 100]).unwrap();
        assert!(!old.exists() && new.exists());
        assert_eq!(fs::read_dir(cache.dir()).unwrap().count(), 5);
        let _ = fs::remove_dir_all(cache.dir());
    }
}
