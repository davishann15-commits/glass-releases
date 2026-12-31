//! Offline playlists: pinned decrypted audio plus a saved playlist snapshot.
//!
//! The audio files live in [`AudioCache`]'s pinned directory, which is never
//! pruned by the streaming cache limit or cleared with the cache. The snapshot
//! is a small JSON file in the app data directory, used to show the playlist
//! and its tracks when the network is unavailable.

use crate::cache::AudioCache;
use crate::catalog::{
    AlbumPage, ArtistRef, ImageSet, LibraryItem, LibraryKind, LibraryV3, PlaylistPage, Track,
    COLLECTION_TRACKS_URI, LIKED_SONGS_PLAYLIST_ID, LIKED_SONGS_URI,
};
use crate::error::SpotifyError;
use crate::user_data;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

pub fn canonical_uri(uri: &str) -> String {
    if uri == LIKED_SONGS_URI || uri == LIKED_SONGS_PLAYLIST_ID {
        COLLECTION_TRACKS_URI.to_string()
    } else {
        uri.to_string()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum OfflineKind {
    #[default]
    Playlist,
    Album,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct OfflinePlaylist {
    pub uri: String,
    pub title: String,
    pub description: String,
    pub owner: String,
    pub owner_id: String,
    pub art: ImageSet,
    pub color: Option<u32>,
    pub tracks: Vec<Track>,
    pub uids: Vec<String>,
    pub members: Vec<crate::catalog::PlaylistMember>,
    pub added_by: Vec<crate::catalog::PlaylistMember>,
    pub total_tracks: u64,
    pub total_ms: u64,
    pub kind: OfflineKind,
    pub artists: Vec<ArtistRef>,
    pub year: String,
    pub album_type: String,
    pub label: String,
    pub copyright: String,
}

impl From<&PlaylistPage> for OfflinePlaylist {
    fn from(p: &PlaylistPage) -> Self {
        Self {
            uri: canonical_uri(&p.uri),
            title: p.title.clone(),
            description: p.description.clone(),
            owner: p.owner.clone(),
            owner_id: p.owner_id.clone(),
            art: p.art.clone(),
            color: p.color,
            tracks: p.tracks.clone(),
            uids: p.uids.clone(),
            members: p.members.clone(),
            added_by: p.added_by.clone(),
            total_tracks: p.total_tracks,
            total_ms: p.total_ms,
            ..Default::default()
        }
    }
}

impl OfflinePlaylist {
    pub fn from_album(a: &AlbumPage) -> Self {
        Self {
            uri: a.uri.clone(),
            title: a.title.clone(),
            owner: a.artist_names.clone(),
            art: a.art.clone(),
            color: a.color,
            tracks: a.tracks.clone(),
            total_tracks: a.tracks.len() as u64,
            total_ms: a.total_ms,
            kind: OfflineKind::Album,
            artists: a.artists.clone(),
            year: a.year.clone(),
            album_type: a.album_type.clone(),
            label: a.label.clone(),
            copyright: a.copyright.clone(),
            ..Default::default()
        }
    }

    pub fn to_album(&self) -> AlbumPage {
        AlbumPage {
            uri: self.uri.clone(),
            title: self.title.clone(),
            artists: self.artists.clone(),
            artist_names: self.owner.clone(),
            art: self.art.clone(),
            color: self.color,
            tracks: self.tracks.clone(),
            total_ms: self.total_ms,
            year: self.year.clone(),
            album_type: self.album_type.clone(),
            label: self.label.clone(),
            copyright: self.copyright.clone(),
            feed: None,
        }
    }

    pub fn to_page(&self) -> PlaylistPage {
        PlaylistPage {
            uri: self.uri.clone(),
            title: self.title.clone(),
            description: self.description.clone(),
            owner: self.owner.clone(),
            owner_id: self.owner_id.clone(),
            art: self.art.clone(),
            color: self.color,
            tracks: self.tracks.clone(),
            uids: self.uids.clone(),
            members: self.members.clone(),
            added_by: self.added_by.clone(),
            total_tracks: self.total_tracks.max(self.tracks.len() as u64),
            total_ms: if self.total_ms > 0 {
                self.total_ms
            } else {
                self.tracks.iter().map(|t| t.duration_ms).sum()
            },
            feed: None,
            made_for: String::new(),
            public: None,
        }
    }

    /// Playable track URIs in playlist order, without duplicates or local files.
    pub fn download_uris(&self) -> Vec<String> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for t in &self.tracks {
            if !can_download_track(t) {
                continue;
            }
            if seen.insert(t.uri.clone()) {
                out.push(t.uri.clone());
            }
        }
        out
    }
}

/// Spotify Ogg streams can start with a small metadata page and carry trailing
/// padding that standard players reject. Cut the file down to its complete
/// Vorbis pages; anything that is not an Ogg file is left alone.
pub fn playable_ogg(data: &[u8]) -> &[u8] {
    if !data.starts_with(b"OggS") {
        return data;
    }
    let page_end = |off: usize| -> Option<(usize, usize)> {
        if off + 27 > data.len() || &data[off..off + 4] != b"OggS" {
            return None;
        }
        let nseg = data[off + 26] as usize;
        let header = 27 + nseg;
        if off + header > data.len() {
            return None;
        }
        let body: usize = data[off + 27..off + header].iter().map(|&b| b as usize).sum();
        let payload = off + header;
        (payload + body <= data.len()).then_some((payload, off + header + body))
    };
    let mut off = 0;
    let mut start = 0;
    let mut end = 0;
    while let Some((payload, next)) = page_end(off) {
        if data.get(payload..payload + 7).is_some_and(|p| p[0] == 1 && &p[1..7] == b"vorbis") {
            start = off;
            end = next;
            off = next;
            while let Some((_, after)) = page_end(off) {
                off = after;
                end = after;
            }
            return &data[start..end];
        }
        off = next;
    }
    data
}

fn can_download_track(t: &Track) -> bool {
    t.playable
        && !t.uri.is_empty()
        && t.uri.starts_with("spotify:")
        && !crate::local_files::is_local_uri(&t.uri)
}

/// File extension of decrypted Spotify audio for an export.
pub fn audio_extension(format: u32) -> &'static str {
    match format {
        16 | 22 => "flac",
        _ => "ogg",
    }
}

/// Filesystem-safe base name for a downloaded track: `Artist - Title`.
pub fn export_file_base(track: &Track) -> String {
    let title = track.title.trim();
    let title = if title.is_empty() { "Track" } else { title };
    let artists = track.artist_names.trim();
    let raw = if artists.is_empty() {
        title.to_string()
    } else {
        format!("{artists} - {title}")
    };
    let mut clean = String::with_capacity(raw.len());
    for ch in raw.chars() {
        let ch = if ch.is_control() || matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
            '_'
        } else {
            ch
        };
        clean.push(ch);
    }
    let clean = clean.trim().trim_end_matches(['.', ' ']).trim();
    // Leave room inside 255 bytes for a reserved-name prefix, numbering and .flac.part.
    let clean: String = clean.char_indices().take(120)
        .take_while(|(i, ch)| i + ch.len_utf8() <= 230).map(|(_, ch)| ch).collect();
    let clean = clean.trim_end_matches(['.', ' ']).trim();
    let clean = if clean.is_empty() { "Track" } else { clean };
    let stem = clean.split('.').next().unwrap_or(clean).to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.as_bytes()[3].is_ascii_digit());
    if reserved {
        format!("_{clean}")
    } else {
        clean.to_string()
    }
}

/// Path for an exported track in `dir`, numbering duplicates instead of overwriting.
pub fn export_file_path(dir: &Path, track: &Track, format: u32) -> PathBuf {
    let base = export_file_base(track);
    let ext = audio_extension(format);
    let mut number = 1u32;
    loop {
        let name = if number == 1 {
            format!("{base}.{ext}")
        } else {
            format!("{base} ({number}).{ext}")
        };
        let path = dir.join(name);
        if !path.exists() {
            return path;
        }
        number += 1;
    }
}

/// A stale partial file must not reserve the song name. Another writer can
/// still finish the same song while this copy is being written.
pub fn write_export(path: &Path, data: &[u8]) -> std::io::Result<()> {
    write_export_with(path, |file| std::io::Write::write_all(file, data))
}

fn write_export_with(
    path: &Path,
    write: impl FnOnce(&mut std::fs::File) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let mut tmp = tempfile::Builder::new().prefix(".rustify-").suffix(".part").tempfile_in(dir)?;
    write(tmp.as_file_mut())?;
    tmp.persist_noclobber(path).map_err(|e| e.error)?;
    Ok(())
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct OfflineManifest {
    pub playlists: HashMap<String, OfflinePlaylist>,
    /// Tracks downloaded on their own, outside a saved playlist or album.
    pub downloaded_tracks: HashSet<String>,
    /// Metadata for those standalone tracks, for the Downloads page.
    pub track_meta: HashMap<String, Track>,
}

impl OfflineManifest {
    pub fn default_path() -> PathBuf {
        user_data::data_dir().join("downloads.json")
    }

    /// Empty if the file can't be read. Use `try_load` before deleting audio.
    pub fn load(path: &Path) -> Self {
        Self::try_load(path).unwrap_or_default()
    }

    /// Only a missing file counts as empty.
    pub fn try_load(path: &Path) -> Result<Self, SpotifyError> {
        match std::fs::read(path) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }

    pub fn load_default() -> Self {
        Self::load(&Self::default_path())
    }

    pub fn save(&self, path: &Path) -> Result<(), SpotifyError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let bytes = serde_json::to_vec_pretty(self)?;
        let tmp = path.with_extension("json.tmp");
        let mut file = std::fs::File::create(&tmp)?;
        std::io::Write::write_all(&mut file, &bytes)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    pub fn save_default(&self) -> Result<(), SpotifyError> {
        self.save(&Self::default_path())
    }

    pub fn is_empty(&self) -> bool {
        self.playlists.is_empty() && self.downloaded_tracks.is_empty()
    }

    pub fn get(&self, uri: &str) -> Option<&OfflinePlaylist> {
        let key = canonical_uri(uri);
        self.playlists
            .get(&key)
            .or_else(|| self.playlists.get(uri))
    }

    /// Whether a saved playlist, album or standalone download includes this track.
    pub fn has_track(&self, uri: &str) -> bool {
        self.downloaded_tracks.contains(uri)
            || self
                .playlists
                .values()
                .any(|p| p.tracks.iter().any(|t| t.uri == uri && can_download_track(t)))
    }

    /// Whether this track itself was pinned, not only through a saved list.
    pub fn is_downloaded_track(&self, uri: &str) -> bool {
        self.downloaded_tracks.contains(uri)
    }

    pub fn insert_track(&mut self, uri: &str) -> bool {
        !uri.is_empty() && self.downloaded_tracks.insert(uri.to_string())
    }

    /// Records a standalone downloaded track with the metadata its row needs.
    pub fn insert_downloaded_track(&mut self, track: &Track) -> bool {
        if !can_download_track(track) {
            return false;
        }
        self.track_meta.insert(track.uri.clone(), track.clone());
        self.insert_track(&track.uri)
    }

    pub fn standalone_tracks(&self) -> Vec<Track> {
        let mut out: Vec<Track> = self
            .downloaded_tracks
            .iter()
            .map(|uri| {
                self.track_meta.get(uri).cloned().unwrap_or_else(|| Track {
                    uri: uri.clone(),
                    title: uri.clone(),
                    playable: true,
                    ..Default::default()
                })
            })
            .collect();
        out.sort_by_cached_key(|t| (t.title.to_lowercase(), t.artist_names.to_lowercase()));
        out
    }

    /// Unique downloadable songs across saved lists and standalone downloads.
    pub fn track_count(&self) -> usize {
        let mut seen: HashSet<&str> = HashSet::new();
        for playlist in self.playlists.values() {
            for track in &playlist.tracks {
                if can_download_track(track) {
                    seen.insert(track.uri.as_str());
                }
            }
        }
        for uri in &self.downloaded_tracks {
            seen.insert(uri.as_str());
        }
        seen.len()
    }

    pub fn insert(&mut self, mut playlist: OfflinePlaylist) {
        playlist.uri = canonical_uri(&playlist.uri);
        self.playlists.insert(playlist.uri.clone(), playlist);
    }

    /// Removes this track's download, including from any saved playlist or album.
    pub fn remove_track_and_unpin(&mut self, uri: &str, cache: &AudioCache) -> bool {
        if !self.remove_track(uri) { return false }
        self.unpin_unused(cache, [uri]);
        true
    }

    fn remove_track(&mut self, uri: &str) -> bool {
        let mut removed = self.downloaded_tracks.remove(uri);
        self.track_meta.remove(uri);
        for playlist in self.playlists.values_mut() {
            let mut kept = Vec::with_capacity(playlist.tracks.len());
            let mut kept_uids = Vec::with_capacity(playlist.uids.len());
            let mut kept_by = Vec::with_capacity(playlist.added_by.len());
            for (i, track) in playlist.tracks.iter().enumerate() {
                if track.uri == uri {
                    removed = true;
                } else {
                    kept.push(track.clone());
                    if let Some(uid) = playlist.uids.get(i) {
                        kept_uids.push(uid.clone());
                    }
                    if let Some(by) = playlist.added_by.get(i) {
                        kept_by.push(by.clone());
                    }
                }
            }
            if kept.len() != playlist.tracks.len() {
                playlist.tracks = kept;
                playlist.uids = kept_uids;
                if !playlist.added_by.is_empty() {
                    playlist.added_by = kept_by;
                }
                playlist.total_tracks = playlist.tracks.len() as u64;
                playlist.total_ms = playlist.tracks.iter().map(|t| t.duration_ms).sum();
            }
        }
        if !removed {
            return false;
        }
        self.playlists.retain(|_, playlist| !playlist.tracks.is_empty());
        true
    }

    pub fn remove_playlist_and_unpin(
        &mut self,
        uri: &str,
        cache: &AudioCache,
    ) -> Option<OfflinePlaylist> {
        let removed = self.remove_playlist(uri)?;
        self.unpin_unused(cache, removed.tracks.iter().map(|t| t.uri.as_str()));
        Some(removed)
    }

    fn remove_playlist(&mut self, uri: &str) -> Option<OfflinePlaylist> {
        self.playlists.remove(&canonical_uri(uri)).or_else(|| self.playlists.remove(uri))
    }

    fn unpin_unused<'a>(&self, cache: &AudioCache, uris: impl IntoIterator<Item = &'a str>) {
        let keep = self.referenced_pin_keys();
        for uri in uris {
            if !uri.is_empty() && !keep.contains(&AudioCache::pin_key(uri)) {
                cache.remove_pin(uri);
            }
        }
    }

    /// Keep the previous manifest and its audio if the change cannot be saved.
    pub fn remove_and_save(&mut self, uri: &str, cache: &AudioCache, path: &Path) -> Result<bool, SpotifyError> {
        let mut next = self.clone();
        let removed = if uri.starts_with("spotify:track:") {
            if !next.remove_track(uri) { return Ok(false) }
            vec![uri.to_owned()]
        } else {
            let Some(list) = next.remove_playlist(uri) else { return Ok(false) };
            list.tracks.into_iter().map(|t| t.uri).collect()
        };
        next.save(path)?;
        *self = next;
        self.unpin_unused(cache, removed.iter().map(String::as_str));
        Ok(true)
    }

    fn referenced_pin_keys(&self) -> HashSet<String> {
        let mut keep = HashSet::new();
        for playlist in self.playlists.values() {
            for track in &playlist.tracks {
                if !track.uri.is_empty() {
                    keep.insert(AudioCache::pin_key(&track.uri));
                }
            }
        }
        for uri in &self.downloaded_tracks {
            if !uri.is_empty() {
                keep.insert(AudioCache::pin_key(uri));
            }
        }
        keep
    }

    /// Removes pinned audio files that no saved playlist references any more.
    pub fn cleanup_orphans(&self, cache: &AudioCache) -> usize {
        cache.remove_pins_not_in(&self.referenced_pin_keys())
    }

    /// Removes audio missing from the saved manifest. Does nothing if it can't be read.
    pub fn cleanup_unsaved(path: &Path, cache: &AudioCache) -> usize {
        Self::try_load(path).map_or(0, |saved| saved.cleanup_orphans(cache))
    }

    /// Drops saved playlists and standalone tracks whose pinned audio is missing.
    pub fn prune_missing(&mut self, cache: &AudioCache) -> bool {
        let before = (self.playlists.len(), self.downloaded_tracks.len());
        self.playlists.retain(|_, playlist| {
            let uris = playlist.download_uris();
            !uris.is_empty() && uris.iter().all(|u| cache.is_pinned(u))
        });
        self.downloaded_tracks.retain(|u| cache.is_pinned(u));
        self.track_meta.retain(|u, _| self.downloaded_tracks.contains(u));
        (self.playlists.len(), self.downloaded_tracks.len()) != before
    }

    /// Playlist entries shown in the library when Spotify cannot be reached.
    pub fn library(&self) -> LibraryV3 {
        let mut items: Vec<LibraryItem> = self
            .playlists
            .values()
            .map(|p| {
                let liked = p.uri == COLLECTION_TRACKS_URI;
                LibraryItem {
                    uri: p.uri.clone(),
                    kind: if liked {
                        LibraryKind::LikedSongs
                    } else if p.kind == OfflineKind::Album {
                        LibraryKind::Album
                    } else {
                        LibraryKind::Playlist
                    },
                    name: p.title.clone(),
                    subtitle: if liked {
                        String::new()
                    } else {
                        p.owner.clone()
                    },
                    art: p.art.clone(),
                    color: p.color,
                    pinned: true,
                    count: Some(p.tracks.len() as u64),
                    added_at: String::new(),
                    played_at: String::new(),
                    year: None,
                }
            })
            .collect();
        items.sort_by_cached_key(|i| i.name.to_lowercase());
        LibraryV3 {
            total_count: items.len() as u64,
            items,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::ArtistRef;

    fn track(id: &str, title: &str) -> Track {
        Track {
            uri: format!("spotify:track:{id}"),
            title: title.into(),
            artist_names: "Artist".into(),
            artists: vec![ArtistRef {
                uri: "spotify:artist:a".into(),
                name: "Artist".into(),
            }],
            duration_ms: 123_000,
            playable: true,
            ..Default::default()
        }
    }

    fn page(uri: &str, title: &str, tracks: Vec<Track>) -> PlaylistPage {
        PlaylistPage {
            uri: uri.into(),
            title: title.into(),
            owner: "You".into(),
            owner_id: "me".into(),
            uids: (0..tracks.len()).map(|i| format!("uid{i}")).collect(),
            total_tracks: tracks.len() as u64,
            total_ms: tracks.iter().map(|t| t.duration_ms).sum(),
            tracks,
            ..Default::default()
        }
    }

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rustify-downloads-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn exported_ogg_keeps_only_the_vorbis_pages() {
        let page = |ht: u8, payload: &[u8]| {
            let mut p = vec![0u8; 27];
            p[..4].copy_from_slice(b"OggS");
            p[5] = ht;
            p[26] = 1;
            p.push(payload.len() as u8);
            p.extend_from_slice(payload);
            p
        };
        let meta = page(0x06, b"stream metadata");
        let vorbis = page(0x02, b"\x01vorbis\x00\x00\x00\x00\x02\x44\xac\x00\x00");
        let audio = page(0x00, b"packet");
        let mut data = meta;
        let start = data.len();
        data.extend_from_slice(&vorbis);
        data.extend_from_slice(&audio);
        let end = data.len();
        data.extend_from_slice(b"junk");
        assert_eq!(playable_ogg(&data), &data[start..end]);
        let flac = b"fLaC\x00\x00\x00\x22";
        assert_eq!(playable_ogg(flac), flac);
    }

    #[test]
    fn roundtrip_and_library_fallback() {
        let dir = temp("roundtrip");
        let path = dir.join("downloads.json");
        let mut manifest = OfflineManifest::default();
        let p = page(
            "spotify:playlist:one",
            "Road",
            vec![track("a", "A"), track("b", "B")],
        );
        let offline = OfflinePlaylist::from(&p);
        assert_eq!(offline.download_uris().len(), 2);
        manifest.insert(offline);
        manifest.save(&path).unwrap();

        let loaded = OfflineManifest::load(&path);
        let got = loaded.get("spotify:playlist:one").expect("saved playlist");
        assert_eq!(got.title, "Road");
        let back = got.to_page();
        assert_eq!(back.tracks.len(), 2);
        assert_eq!(back.uids, vec!["uid0", "uid1"]);
        assert_eq!(back.total_tracks, 2);
        let library = loaded.library();
        assert_eq!(library.items.len(), 1);
        assert_eq!(library.items[0].name, "Road");
        assert_eq!(library.items[0].kind, LibraryKind::Playlist);
        assert!(library.items[0].pinned);
        assert!(loaded.has_track("spotify:track:a"));
        assert!(!loaded.has_track("spotify:track:missing"));
        assert!(!loaded.has_track(""));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn standalone_downloads_roundtrip_and_unpin() {
        let dir = temp("single");
        let path = dir.join("downloads.json");
        let cache = AudioCache::new(dir.join("audio"), 1024);
        cache
            .put_pinned("spotify:track:s", 1, &vec![1u8; 128])
            .unwrap();
        let mut manifest = OfflineManifest::default();
        assert!(manifest.insert_track("spotify:track:s"));
        assert!(!manifest.insert_track(""));
        manifest.save(&path).unwrap();

        let mut loaded = OfflineManifest::load(&path);
        assert!(loaded.has_track("spotify:track:s"));
        assert!(loaded.is_downloaded_track("spotify:track:s"));
        assert!(!loaded.is_empty());
        assert_eq!(loaded.cleanup_orphans(&cache), 0);
        assert!(loaded.remove_track_and_unpin("spotify:track:s", &cache));
        assert!(!loaded.has_track("spotify:track:s"));
        assert!(!cache.is_pinned("spotify:track:s"));
        assert!(loaded.is_empty());

        let mut missing = OfflineManifest::default();
        missing.insert_track("spotify:track:gone");
        assert!(missing.prune_missing(&cache));
        assert!(missing.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn removing_track_download_from_playlist_manifest_keeps_other_tracks() {
        let dir = temp("playlist-track");
        let cache = AudioCache::new(dir.join("audio"), 1024);
        for id in ["a", "b"] {
            cache
                .put_pinned(&format!("spotify:track:{id}"), 1, &vec![1u8; 128])
                .unwrap();
        }
        let mut manifest = OfflineManifest::default();
        manifest.insert(OfflinePlaylist::from(&page(
            "spotify:playlist:one",
            "One",
            vec![track("a", "A"), track("b", "B")],
        )));
        assert!(manifest.remove_track_and_unpin("spotify:track:a", &cache));
        assert!(!manifest.has_track("spotify:track:a"));
        assert!(manifest.has_track("spotify:track:b"));
        assert!(!cache.is_pinned("spotify:track:a"));
        assert!(cache.is_pinned("spotify:track:b"));
        let p = manifest.get("spotify:playlist:one").unwrap();
        assert_eq!(p.tracks.len(), 1);
        assert_eq!(p.uids, vec!["uid1"]);
        assert_eq!(p.total_tracks, 1);
        assert!(!manifest.remove_track_and_unpin("spotify:track:missing", &cache));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn album_download_roundtrips_as_an_album() {
        let dir = temp("album");
        let path = dir.join("downloads.json");
        let mut manifest = OfflineManifest::default();
        let album = AlbumPage {
            uri: "spotify:album:strange".into(),
            title: "Strange".into(),
            artists: vec![ArtistRef { uri: "spotify:artist:f".into(), name: "F!xmexed".into() }],
            artist_names: "F!xmexed, LeoTHM".into(),
            tracks: vec![track("s1", "Strange"), track("s2", "Strange - Slowed")],
            total_ms: 246_000,
            year: "2026".into(),
            album_type: "album".into(),
            label: "2026 Tribal Trap".into(),
            copyright: "2026 Tribal Trap".into(),
            ..Default::default()
        };
        manifest.insert(OfflinePlaylist::from_album(&album));
        manifest.save(&path).unwrap();
        let loaded = OfflineManifest::load(&path);
        let got = loaded.get("spotify:album:strange").expect("saved album");
        assert_eq!(got.kind, OfflineKind::Album);
        assert_eq!(got.download_uris().len(), 2);
        let back = got.to_album();
        assert_eq!((back.title.as_str(), back.artist_names.as_str(), back.year.as_str()), ("Strange", "F!xmexed, LeoTHM", "2026"));
        assert_eq!(back.tracks.len(), 2);
        let library = loaded.library();
        assert_eq!(library.items[0].kind, LibraryKind::Album);
        assert_eq!(library.items[0].subtitle, "F!xmexed, LeoTHM");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn liked_alias_and_corrupt_manifest() {
        let dir = temp("liked");
        let mut manifest = OfflineManifest::default();
        manifest.insert(OfflinePlaylist::from(&page(
            LIKED_SONGS_URI,
            "Liked Songs",
            vec![track("a", "A")],
        )));
        assert!(manifest.get(COLLECTION_TRACKS_URI).is_some());
        assert!(manifest.get(LIKED_SONGS_URI).is_some());
        assert_eq!(
            manifest.library().items[0].kind,
            LibraryKind::LikedSongs
        );
        let path = dir.join("downloads.json");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, b"{not json").unwrap();
        assert!(OfflineManifest::load(&path).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn removing_a_download_waits_for_the_manifest() {
        let dir = temp("remove-save");
        let cache = AudioCache::new(&dir, 1024);
        let t = track("a", "One");
        let mut saved = OfflineManifest::default();
        saved.insert_downloaded_track(&t);
        let list = "spotify:playlist:p";
        saved.insert(OfflinePlaylist::from(&page(list, "List", vec![t.clone()])));
        cache.put_pinned(&t.uri, 1, &[1; 100]).unwrap();
        let path = dir.join("saved.json");
        saved.save(&path).unwrap();
        for uri in [list, t.uri.as_str()] {
            assert!(saved.remove_and_save(uri, &cache, &path.join("blocked")).is_err());
            assert!(saved.get(list).is_some() && saved.is_downloaded_track(&t.uri));
            assert!(cache.is_pinned(&t.uri));
        }
        assert!(saved.remove_and_save(list, &cache, &path).unwrap());
        assert!(cache.is_pinned(&t.uri));
        assert!(saved.remove_and_save(&t.uri, &cache, &path).unwrap());
        assert!(!cache.is_pinned(&t.uri));
        assert!(OfflineManifest::try_load(&path).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn removing_playlist_keeps_shared_pins_and_cleans_orphans() {
        let dir = temp("shared");
        let cache = AudioCache::new(dir.join("audio"), 1024);
        let data = vec![4u8; 128];
        for id in ["shared", "unique", "orphan"] {
            cache
                .put_pinned(&format!("spotify:track:{id}"), 1, &data)
                .unwrap();
        }
        let mut manifest = OfflineManifest::default();
        manifest.insert(OfflinePlaylist::from(&page(
            "spotify:playlist:one",
            "One",
            vec![track("shared", "S"), track("unique", "U")],
        )));
        manifest.insert(OfflinePlaylist::from(&page(
            "spotify:playlist:two",
            "Two",
            vec![track("shared", "S")],
        )));
        assert_eq!(manifest.cleanup_orphans(&cache), 1);
        assert!(!cache.is_pinned("spotify:track:orphan"));

        manifest
            .remove_playlist_and_unpin("spotify:playlist:one", &cache)
            .expect("removed");
        assert!(cache.is_pinned("spotify:track:shared"));
        assert!(!cache.is_pinned("spotify:track:unique"));
        manifest
            .remove_playlist_and_unpin("spotify:playlist:two", &cache)
            .expect("removed");
        assert!(!cache.is_pinned("spotify:track:shared"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn prune_missing_drops_incomplete_playlists() {
        let dir = temp("missing");
        let cache = AudioCache::new(dir.join("audio"), 1024);
        cache
            .put_pinned("spotify:track:a", 1, &vec![1u8; 128])
            .unwrap();
        let mut manifest = OfflineManifest::default();
        manifest.insert(OfflinePlaylist::from(&page(
            "spotify:playlist:good",
            "Good",
            vec![track("a", "A")],
        )));
        manifest.insert(OfflinePlaylist::from(&page(
            "spotify:playlist:bad",
            "Bad",
            vec![track("a", "A"), track("missing", "M")],
        )));
        assert!(manifest.prune_missing(&cache));
        assert!(manifest.get("spotify:playlist:good").is_some());
        assert!(manifest.get("spotify:playlist:bad").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn long_export_names_leave_room_for_the_suffix() {
        let mut t = track("a", &"\u{754c}".repeat(90));
        t.artist_names.clear();
        let base = export_file_base(&t);
        assert!(t.title.starts_with(&base));
        assert!(!base.is_empty());
        assert!(format!("{base} (4294967295).flac.part").len() <= 255);
    }

    #[test]
    fn export_names_are_safe_and_never_overwrite() {
        let dir = temp("export");
        std::fs::create_dir_all(&dir).unwrap();
        let mut t = track("a", "A/B:C?");
        t.artist_names = "AC/DC".into();
        assert_eq!(export_file_base(&t), "AC_DC - A_B_C_");
        assert_eq!(audio_extension(16), "flac");
        assert_eq!(audio_extension(22), "flac");
        assert_eq!(audio_extension(2), "ogg");
        let first = export_file_path(&dir, &t, 2);
        assert_eq!(first.file_name().unwrap(), "AC_DC - A_B_C_.ogg");
        std::fs::write(&first, b"x").unwrap();
        let second = export_file_path(&dir, &t, 2);
        assert_eq!(second.file_name().unwrap(), "AC_DC - A_B_C_ (2).ogg");
        assert!(!second.exists());
        t.title = "CON".into();
        t.artist_names.clear();
        assert_eq!(export_file_base(&t), "_CON");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_interrupted_export_does_not_reserve_the_final_name() {
        let dir = temp("partial-export");
        std::fs::create_dir_all(&dir).unwrap();
        let t = track("a", "Example");
        let first = export_file_path(&dir, &t, 2);
        let part = first.with_extension("ogg.part");
        std::fs::write(&part, b"existing").unwrap();
        let next = export_file_path(&dir, &t, 2);
        assert_eq!(first, next);
        write_export(&next, b"complete").unwrap();
        assert_eq!(std::fs::read(&first).unwrap(), b"complete");
        assert_eq!(std::fs::read(&part).unwrap(), b"existing");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_exports_clean_up_only_their_own_temporary_file() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("song.ogg");
        assert!(write_export_with(&path, |f| {
            f.write_all(b"partial")?;
            Err(std::io::Error::other("write failed"))
        }).is_err());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        assert!(write_export_with(&path, |f| {
            std::fs::write(&path, b"other")?;
            f.write_all(b"mine")
        }).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"other");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn unreadable_manifest_keeps_the_downloaded_audio() {
        let dir = temp("unreadable");
        let path = dir.join("downloads.json");
        let cache = AudioCache::new(dir.join("audio"), 1024);
        cache.put_pinned("spotify:track:a", 1, &[1u8; 128]).unwrap();
        std::fs::write(&path, b"{not json").unwrap();
        assert!(OfflineManifest::try_load(&path).is_err());
        assert_eq!(OfflineManifest::cleanup_unsaved(&path, &cache), 0);
        assert!(cache.is_pinned("spotify:track:a"));

        std::fs::remove_file(&path).unwrap();
        assert_eq!(OfflineManifest::cleanup_unsaved(&path, &cache), 1);
        assert!(!cache.is_pinned("spotify:track:a"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
