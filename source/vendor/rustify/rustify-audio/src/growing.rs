//! Audio that can be played while it is still being downloaded.
//!
//! One writer appends decoded-container bytes, any number of readers follow it
//! and block when they catch up. The bytes live in a file when there is one to
//! write to, so a long track does not have to stay in memory.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;
use symphonia::core::io::MediaSource;

/// Data a reader waits for before it starts, so the first packets decode
/// without stuttering.
pub const START_BYTES: u64 = 64 * 1024;
/// Data a reader waits for after it ran dry, so playback does not stutter on
/// every arriving chunk.
const REFILL_BYTES: u64 = 192 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Status {
    Running,
    Complete,
    Failed(String),
}

struct State {
    len: u64,
    status: Status,
    memory: Vec<u8>,
}

pub struct GrowingAudio {
    file: Option<File>,
    state: Mutex<State>,
    changed: Condvar,
}

impl GrowingAudio {
    fn with(file: Option<File>) -> Arc<Self> {
        Arc::new(Self {
            file,
            state: Mutex::new(State {
                len: 0,
                status: Status::Running,
                memory: Vec::new(),
            }),
            changed: Condvar::new(),
        })
    }

    pub fn in_memory() -> Arc<Self> {
        Self::with(None)
    }

    /// `file` must be empty and open for reading and writing.
    pub fn in_file(file: File) -> Arc<Self> {
        Self::with(Some(file))
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Appends the next bytes. Only one thread may write.
    pub fn push(&self, data: &[u8]) -> io::Result<()> {
        if data.is_empty() {
            return Ok(());
        }
        let at = self.state().len;
        if let Some(file) = &self.file {
            write_all_at(file, data, at)?;
        }
        let mut state = self.state();
        if self.file.is_none() {
            state.memory.extend_from_slice(data);
        }
        state.len += data.len() as u64;
        drop(state);
        self.changed.notify_all();
        Ok(())
    }

    pub fn finish(&self) {
        self.settle(Status::Complete);
    }

    /// Stops readers once they have used up what already arrived.
    pub fn fail(&self, message: impl Into<String>) {
        self.settle(Status::Failed(message.into()));
    }

    fn settle(&self, status: Status) {
        let mut state = self.state();
        if state.status == Status::Running {
            state.status = status;
        }
        drop(state);
        self.changed.notify_all();
    }

    pub fn len(&self) -> u64 {
        self.state().len
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn is_complete(&self) -> bool {
        self.state().status == Status::Complete
    }

    /// True while more bytes may still arrive.
    pub fn is_running(&self) -> bool {
        self.state().status == Status::Running
    }

    /// Why the download ended early, if it did.
    pub fn error(&self) -> Option<String> {
        match &self.state().status {
            Status::Failed(message) => Some(message.clone()),
            _ => None,
        }
    }

    /// Waits up to `wait` for enough data to start decoding. An ended download
    /// counts as ready: opening it reports what went wrong.
    pub fn wait_ready(&self, wait: Duration) -> bool {
        let ready = |s: &State| s.len >= START_BYTES || s.status != Status::Running;
        let state = self.state();
        let (state, _) = self
            .changed
            .wait_timeout_while(state, wait, |s| !ready(s))
            .unwrap_or_else(|e| e.into_inner());
        ready(&state)
    }

    /// Everything that has arrived so far.
    pub fn to_vec(&self) -> io::Result<Vec<u8>> {
        let len = self.len();
        let mut data = vec![0; len as usize];
        let mut done = 0;
        while done < data.len() {
            let n = self.copy_at(done as u64, &mut data[done..])?;
            if n == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            done += n;
        }
        Ok(data)
    }

    /// Reads bytes that are known to have arrived.
    fn copy_at(&self, at: u64, buf: &mut [u8]) -> io::Result<usize> {
        match &self.file {
            Some(file) => read_at(file, buf, at),
            None => {
                let state = self.state();
                let from = state.memory.get(at as usize..).unwrap_or_default();
                let n = from.len().min(buf.len());
                buf[..n].copy_from_slice(&from[..n]);
                Ok(n)
            }
        }
    }

    /// Reads at `at`, waiting for the writer if needed. 0 means the end.
    fn read_at(&self, at: u64, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let mut state = self.state();
        if at >= state.len && state.status == Status::Running {
            let enough = at.saturating_add(if at == 0 { START_BYTES } else { REFILL_BYTES });
            state = self
                .changed
                .wait_while(state, |s| s.status == Status::Running && s.len < enough)
                .unwrap_or_else(|e| e.into_inner());
        }
        let ready = state.len.saturating_sub(at);
        if ready == 0 {
            return match &state.status {
                Status::Failed(message) => Err(io::Error::other(message.clone())),
                _ => Ok(0),
            };
        }
        drop(state);
        let n = ready.min(buf.len() as u64) as usize;
        match self.copy_at(at, &mut buf[..n])? {
            0 => Err(io::ErrorKind::UnexpectedEof.into()),
            n => Ok(n),
        }
    }
}

#[cfg(unix)]
fn read_at(file: &File, buf: &mut [u8], at: u64) -> io::Result<usize> {
    std::os::unix::fs::FileExt::read_at(file, buf, at)
}

#[cfg(windows)]
fn read_at(file: &File, buf: &mut [u8], at: u64) -> io::Result<usize> {
    std::os::windows::fs::FileExt::seek_read(file, buf, at)
}

#[cfg(unix)]
fn write_all_at(file: &File, data: &[u8], at: u64) -> io::Result<()> {
    std::os::unix::fs::FileExt::write_all_at(file, data, at)
}

#[cfg(windows)]
fn write_all_at(file: &File, mut data: &[u8], mut at: u64) -> io::Result<()> {
    while !data.is_empty() {
        let n = std::os::windows::fs::FileExt::seek_write(file, data, at)?;
        if n == 0 {
            return Err(io::ErrorKind::WriteZero.into());
        }
        data = &data[n..];
        at += n as u64;
    }
    Ok(())
}

/// Follows a [`GrowingAudio`]. Whether it can seek is settled when
/// it is opened: the container readers look at the end of a seekable source
/// straight away, which must not wait for the whole download. Seeking itself
/// always works and simply waits for the bytes at the new position.
pub(crate) struct GrowingReader {
    audio: Arc<GrowingAudio>,
    pos: u64,
    complete: Option<u64>,
}

impl GrowingReader {
    pub(crate) fn new(audio: &Arc<GrowingAudio>) -> Self {
        let state = audio.state();
        let complete = (state.status == Status::Complete).then_some(state.len);
        drop(state);
        Self {
            audio: audio.clone(),
            pos: 0,
            complete,
        }
    }
}

impl Read for GrowingReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.audio.read_at(self.pos, buf)?;
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for GrowingReader {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let pos = match (to, self.complete) {
            (SeekFrom::Start(n), _) => Some(n),
            (SeekFrom::Current(n), _) => self.pos.checked_add_signed(n),
            (SeekFrom::End(n), Some(len)) => len.checked_add_signed(n),
            (SeekFrom::End(_), None) => return Err(io::ErrorKind::Unsupported.into()),
        };
        self.pos = pos.ok_or(io::ErrorKind::InvalidInput)?;
        Ok(self.pos)
    }
}

impl MediaSource for GrowingReader {
    fn is_seekable(&self) -> bool {
        self.complete.is_some()
    }

    fn byte_len(&self) -> Option<u64> {
        self.complete
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn temp_file() -> File {
        let path = std::env::temp_dir().join(format!(
            "rustify-growing-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let file = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&path)
            .unwrap();
        #[cfg(unix)]
        std::fs::remove_file(&path).unwrap();
        file
    }

    #[test]
    fn reader_follows_the_writer_to_the_end() {
        for audio in [
            GrowingAudio::in_memory(),
            GrowingAudio::in_file(temp_file()),
        ] {
            let data: Vec<u8> = (0..500_000u32).map(|i| (i * 7) as u8).collect();
            let mut reader = GrowingReader::new(&audio);
            assert!(!reader.is_seekable() && reader.byte_len().is_none());
            let writer = {
                let (audio, data) = (audio.clone(), data.clone());
                std::thread::spawn(move || {
                    for part in data.chunks(33_333) {
                        audio.push(part).unwrap();
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    audio.finish();
                })
            };
            let mut got = Vec::new();
            reader.read_to_end(&mut got).unwrap();
            writer.join().unwrap();
            assert!(got == data);
            assert!(audio.to_vec().unwrap() == data);
            let done = GrowingReader::new(&audio);
            assert_eq!(done.byte_len(), Some(500_000));
        }
    }

    #[test]
    fn failure_wakes_a_waiting_reader_and_keeps_its_message() {
        let audio = GrowingAudio::in_memory();
        audio.push(&[1; 10]).unwrap();
        let mut reader = GrowingReader::new(&audio);
        let mut buf = [0; 64];
        assert_eq!(reader.read(&mut buf).unwrap(), 10);
        let waiting = std::thread::spawn(move || reader.read(&mut [0; 8]));
        std::thread::sleep(Duration::from_millis(20));
        audio.fail("connection lost");
        audio.finish();
        assert!(!audio.is_complete());
        let err = waiting.join().unwrap().unwrap_err();
        assert_eq!(err.to_string(), "connection lost");
    }

    #[test]
    fn readiness_does_not_wait_for_the_whole_file() {
        let audio = GrowingAudio::in_memory();
        let start = Instant::now();
        assert!(!audio.wait_ready(Duration::from_millis(5)));
        audio.push(&vec![0; START_BYTES as usize]).unwrap();
        assert!(audio.wait_ready(Duration::from_secs(30)));
        assert!(start.elapsed() < Duration::from_secs(10));
        assert!(audio.is_running());
    }
}
