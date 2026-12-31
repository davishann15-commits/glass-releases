//! Discord Rich Presence (raw IPC over `\\.\pipe\discord-ipc-N` on Windows,
//! Unix domain sockets on Linux/macOS).
//!
//! Every install uses the built-in public application id [`DEFAULT_CLIENT_ID`].
//! The CLI accepts `RUSTIFY_DISCORD_CLIENT_ID` for development/testing.
//! Optional application logo asset key (e.g. `rustify_logo`) via
//! `RUSTIFY_DISCORD_ASSET` or `%LOCALAPPDATA%\rustify\discord_asset.txt`.

use crate::{catalog::Track, user_data::data_dir};
use serde_json::{json, Value};
use std::fs;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug, Default)]
pub struct DiscordActivity {
    pub details: String,
    pub state: String,
    pub start_timestamp: Option<u64>,
    pub end_timestamp: Option<u64>,
    cover: Option<String>,
    link: Option<String>,
}

impl DiscordActivity {
    pub fn now(details: impl Into<String>, state: impl Into<String>) -> Self {
        Self {
            details: details.into(),
            state: state.into(),
            start_timestamp: Some(
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0),
            ),
            ..Self::default()
        }
    }

    /// Builds an activity for a track/position; the timer is adjusted by the
    /// current playback position so Discord shows the right elapsed time.
    pub fn for_track(track: &Track, position_ms: u64, duration_ms: u64) -> Self {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let start = now.saturating_sub(position_ms / 1000);
        let end_timestamp = (duration_ms > position_ms)
            .then(|| start.saturating_add(duration_ms / 1000));
        let link = public_link(&track.uri);
        let cover = link
            .as_ref()
            .and_then(|_| track.art.pick(512))
            .filter(|url| {
                url.strip_prefix("https://i.scdn.co/image/")
                    .is_some_and(|id| {
                        !id.is_empty()
                            && id.len() <= 128
                            && id.bytes().all(|c| c.is_ascii_alphanumeric())
                    })
            });
        Self {
            details: track.title.clone(),
            state: track.artist_names.trim().to_owned(),
            start_timestamp: Some(start),
            end_timestamp,
            cover,
            link,
        }
    }
}

// Never turn local paths, private playlist URIs or DJ requests into public links.
fn public_link(uri: &str) -> Option<String> {
    let (kind, id) = uri.strip_prefix("spotify:")?.split_once(':')?;
    if matches!(kind, "track" | "episode")
        && id.len() == 22
        && id.bytes().all(|c| c.is_ascii_alphanumeric())
    {
        Some(format!("https://open.spotify.com/{kind}/{id}"))
    } else {
        None
    }
}

#[derive(Clone)]
pub struct DiscordPresence {
    tx: Sender<Option<DiscordActivity>>,
    connected: Arc<AtomicBool>,
}

impl DiscordPresence {
    pub fn connected(&self) -> bool {
        self.connected.load(Ordering::Relaxed)
    }

    pub fn set(&self, activity: DiscordActivity) {
        let _ = self.tx.send(Some(activity));
    }

    pub fn clear(&self) {
        let _ = self.tx.send(None);
    }
}

/// Public application registered for Rustify's desktop Rich Presence.
pub const DEFAULT_CLIENT_ID: &str = "1583970475883626640";
const GITHUB_URL: &str = "https://github.com/Davidonchik/rustify";
const RUSTIFY_LOGO: &str =
    "https://raw.githubusercontent.com/Davidonchik/rustify/5ccb0c341df56d99595b188a97925e73994fabb7/assets/rustify_logo_512.png";

pub fn configured_client_id() -> Option<String> {
    if let Ok(id) = std::env::var("RUSTIFY_DISCORD_CLIENT_ID") {
        let id = id.trim();
        if valid_client_id(id) {
            return Some(id.to_string());
        }
    }
    Some(DEFAULT_CLIENT_ID.to_string())
}

pub fn configured_asset() -> Option<String> {
    if let Ok(asset) = std::env::var("RUSTIFY_DISCORD_ASSET") {
        let trimmed = asset.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    let path = data_dir().join("discord_asset.txt");
    let raw = fs::read_to_string(path).ok()?;
    let asset = raw.trim();
    (!asset.is_empty()).then(|| asset.to_string())
}

pub fn valid_client_id(id: &str) -> bool {
    let id = id.trim();
    (17..=20).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_digit())
}

/// Starts desktop Rich Presence using the registered Rustify application.
pub fn spawn() -> Option<DiscordPresence> {
    Some(spawn_with_client_id(DEFAULT_CLIENT_ID, configured_asset()))
}

/// Performs only the IPC handshake (for diagnostics / CLI tests).
pub fn test_handshake(client_id: &str) -> bool {
    connect(client_id.trim(), &mut || false).is_some()
}

/// Starts Rich Presence with an explicit client id (used by tests/CLI).
pub fn spawn_with_client_id(client_id: &str, asset: Option<String>) -> DiscordPresence {
    let (tx, rx) = mpsc::channel::<Option<DiscordActivity>>();
    let client_id = client_id.trim().to_string();
    let connected = Arc::new(AtomicBool::new(false));
    let status = connected.clone();
    thread::spawn(move || run_loop(client_id, asset, rx, status));
    DiscordPresence { tx, connected }
}

/// Discord refuses an activity with a text shorter than 2 or longer than 128 units of UTF-16.
fn text_field(s: &str) -> Option<String> {
    let mut out = String::new();
    let mut len = 0;
    for ch in s.trim().chars() {
        len += ch.len_utf16();
        if len > 128 {
            break;
        }
        out.push(ch);
    }
    if out.encode_utf16().count() == 1 {
        out.push('\u{3164}'); // Blank, and not trimmed like a space.
    }
    (!out.is_empty()).then_some(out)
}

fn activity_json(activity: &DiscordActivity, asset: Option<&str>) -> Value {
    let mut obj = serde_json::Map::new();
    if let Some(details) = text_field(&activity.details) {
        obj.insert("details".into(), json!(details));
    }
    obj.insert("type".into(), json!(2)); // Listening
    if let Some(state) = text_field(&activity.state) {
        obj.insert("state".into(), json!(state));
    }
    if let Some(start) = activity.start_timestamp {
        let mut times = json!({ "start": start });
        if let Some(end) = activity.end_timestamp.filter(|&end| end > start) {
            times["end"] = json!(end);
        }
        obj.insert("timestamps".into(), times);
    }
    let logo = asset.filter(|s| !s.is_empty()).unwrap_or(RUSTIFY_LOGO);
    let mut assets = if let Some(cover) = &activity.cover {
        json!({ "large_image": cover })
    } else {
        json!({ "large_image": logo })
    };
    if let Some(url) = &activity.link {
        obj.insert("details_url".into(), json!(url));
        if activity.cover.is_some() {
            assets["large_url"] = json!(url);
        }
    }
    obj.insert(
        "buttons".into(),
        json!([{ "label": "GitHub", "url": GITHUB_URL }]),
    );
    obj.insert("assets".into(), assets);
    Value::Object(obj)
}

fn set_activity_json(
    pid: u32,
    activity: Option<&DiscordActivity>,
    asset: Option<&str>,
    nonce: u64,
) -> Value {
    let act = match activity {
        Some(a) => activity_json(a, asset),
        None => Value::Null,
    };
    json!({
        "cmd": "SET_ACTIVITY",
        "args": { "pid": pid, "activity": act },
        "nonce": format!("rustify-{nonce}")
    })
}

/// Discord lets an application connect twice a minute, and the next one waits for its turn. Who
/// hangs up before that has to wait again.
const TURN: Duration = Duration::from_secs(70);

fn connect(client_id: &str, stop: &mut dyn FnMut() -> bool) -> Option<imp::Pipe> {
    handshake(imp::pipes(), client_id, stop)
}

fn handshake(
    pipes: impl Iterator<Item = imp::Pipe>,
    client_id: &str,
    stop: &mut dyn FnMut() -> bool,
) -> Option<imp::Pipe> {
    let hello = json!({ "v": 1, "client_id": client_id }).to_string();
    let mut waiting = Vec::new();
    for mut pipe in pipes {
        if pipe.write_frame(0, hello.as_bytes()).is_err() {
            continue;
        }
        match pipe.read_frame(Duration::from_secs(2)) {
            Ok(Some((1, payload))) if ready(&payload) => return Some(pipe),
            Ok(None) => waiting.push(pipe),
            _ => {}
        }
    }
    let start = Instant::now();
    while !waiting.is_empty() && start.elapsed() < TURN && !stop() {
        let mut i = 0;
        while i < waiting.len() {
            match waiting[i].read_frame(Duration::from_millis(300)) {
                Ok(Some((1, payload))) if ready(&payload) => return Some(waiting.swap_remove(i)),
                Ok(None) => i += 1,
                _ => {
                    waiting.remove(i);
                }
            }
        }
    }
    None
}

fn run_loop(
    client_id: String,
    asset: Option<String>,
    rx: Receiver<Option<DiscordActivity>>,
    status: Arc<AtomicBool>,
) {
    let mut conn: Option<imp::Pipe> = None;
    let mut pending: Option<Option<DiscordActivity>> = None;
    let mut nonce = 1u64;
    let mut last = None;
    loop {
        status.store(conn.is_some(), Ordering::Relaxed);
        if conn.is_none() {
            // A disconnected Discord must not leave a retry thread alive after
            // sign-out or publish stale activity when Discord finally starts.
            loop {
                match rx.try_recv() {
                    Ok(activity) => pending = Some(activity),
                    Err(mpsc::TryRecvError::Disconnected) => return,
                    Err(mpsc::TryRecvError::Empty) => break,
                }
            }
            let msg = match pending.take() {
                Some(m) => Some(m),
                None => match rx.recv_timeout(Duration::from_secs(2)) {
                    Ok(m) => Some(m),
                    Err(mpsc::RecvTimeoutError::Timeout) => None,
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                },
            };
            if let Some(m) = msg {
                last = m.clone();
                if m.is_none() {
                    continue;
                }
                // What plays can change until Discord answers.
                let mut now = m;
                let mut gone = false;
                conn = connect(&client_id, &mut || {
                    loop {
                        match rx.try_recv() {
                            Ok(activity) => now = activity,
                            Err(e) => {
                                gone = e == mpsc::TryRecvError::Disconnected;
                                return gone;
                            }
                        }
                    }
                });
                if gone {
                    return;
                }
                last = now.clone();
                pending = Some(now);
                if conn.is_none() {
                    thread::sleep(Duration::from_millis(1000));
                }
            }
            continue;
        }
        if let Some(m) = pending.take() {
            if lost(send_activity(
                conn.as_mut().unwrap(),
                pid(),
                m.as_ref(),
                asset.as_deref(),
                &mut nonce,
            )) {
                conn = None;
                pending = Some(m);
                thread::sleep(Duration::from_millis(1000));
            }
            continue;
        }
        let pipe = conn.as_mut().unwrap();
        match rx.recv_timeout(Duration::from_secs(5)) {
            Ok(mut m) => {
                while let Ok(latest) = rx.try_recv() {
                    m = latest;
                }
                last = m.clone();
                if lost(send_activity(pipe, pid(), m.as_ref(), asset.as_deref(), &mut nonce)) {
                    conn = None;
                    pending = Some(m);
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if !pipe.is_connected() {
                    conn = None;
                    pending = Some(last.clone());
                } else {
                    pipe.drain_available();
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                let _ = send_activity(pipe, pid(), None, asset.as_deref(), &mut nonce);
                return;
            }
        }
    }
}

fn pid() -> u32 {
    std::process::id()
}

#[derive(Debug, PartialEq)]
enum Failure {
    Refused,
    Lost,
}

impl From<()> for Failure {
    fn from(_: ()) -> Self {
        Self::Lost
    }
}

/// Whether to connect again. Discord would refuse the same activity again too.
fn lost(sent: Result<Value, Failure>) -> bool {
    matches!(sent, Err(Failure::Lost))
}

fn send_activity(
    pipe: &mut imp::Pipe,
    pid: u32,
    activity: Option<&DiscordActivity>,
    asset: Option<&str>,
    nonce: &mut u64,
) -> Result<Value, Failure> {
    let msg = set_activity_json(pid, activity, asset, *nonce);
    *nonce = nonce.wrapping_add(1);
    let data = serde_json::to_vec(&msg).map_err(|_| Failure::Refused)?;
    pipe.write_frame(1, &data)?;
    // A successful pipe write does not mean Discord accepted the activity.
    for _ in 0..5 {
        let (op, bytes) = pipe.read_frame(Duration::from_secs(2))?.ok_or(())?;
        match op {
            3 => pipe.write_frame(4, &bytes)?,
            1 => {
                let v: Value = serde_json::from_slice(&bytes).map_err(|_| ())?;
                if let Some(ok) = accepted(&v, &msg) {
                    return if ok { Ok(v) } else { Err(Failure::Refused) };
                }
            }
            _ => return Err(Failure::Lost),
        }
    }
    Err(Failure::Lost)
}

fn ready(payload: &[u8]) -> bool {
    serde_json::from_slice::<Value>(payload).is_ok_and(|v| v["evt"] == "READY")
}

fn accepted(reply: &Value, request: &Value) -> Option<bool> {
    if reply["nonce"] != request["nonce"] {
        return None;
    }
    Some(reply["cmd"] == "SET_ACTIVITY" && reply["evt"] != "ERROR")
}

fn frame(op: u32, payload: &[u8]) -> Vec<u8> {
    let mut frame = op.to_le_bytes().to_vec();
    frame.extend((payload.len() as u32).to_le_bytes());
    frame.extend(payload);
    frame
}

impl imp::Pipe {
    /// The next frame, or `None` when none came in time.
    fn read_frame(&mut self, timeout: Duration) -> Result<Option<(u32, Vec<u8>)>, ()> {
        let mut header = [0u8; 8];
        if !self.fill(&mut header, timeout)? {
            return Ok(None);
        }
        let [op, len] = [0, 4].map(|i| u32::from_le_bytes(header[i..i + 4].try_into().unwrap()));
        if len > 1024 * 1024 {
            return Err(());
        }
        let mut payload = vec![0u8; len as usize];
        if !self.fill(&mut payload, timeout)? {
            return Err(());
        }
        Ok(Some((op, payload)))
    }
}

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;
    use std::ptr;
    use std::time::Duration;

    type Handle = *mut c_void;
    const INVALID_HANDLE_VALUE: Handle = -1isize as Handle;
    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const OPEN_EXISTING: u32 = 3;

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateFileW(
            name: *const u16,
            access: u32,
            share: u32,
            sa: *mut c_void,
            disposition: u32,
            flags: u32,
            template: Handle,
        ) -> Handle;
        fn WriteFile(
            handle: Handle,
            buf: *const u8,
            len: u32,
            written: *mut u32,
            overlapped: *mut c_void,
        ) -> i32;
        fn ReadFile(
            handle: Handle,
            buf: *mut u8,
            len: u32,
            read: *mut u32,
            overlapped: *mut c_void,
        ) -> i32;
        fn PeekNamedPipe(
            handle: Handle,
            buf: *mut c_void,
            len: u32,
            read: *mut u32,
            avail: *mut u32,
            left: *mut u32,
        ) -> i32;
        fn CloseHandle(handle: Handle) -> i32;
    }

    pub struct Pipe {
        handle: Handle,
    }

    unsafe impl Send for Pipe {}

    impl Drop for Pipe {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.handle);
            }
        }
    }

    impl Pipe {
        pub fn write_frame(&mut self, op: u32, payload: &[u8]) -> Result<(), ()> {
            self.write_all(&super::frame(op, payload))
        }

        fn write_all(&mut self, mut data: &[u8]) -> Result<(), ()> {
            while !data.is_empty() {
                let mut written = 0u32;
                let ok = unsafe {
                    WriteFile(
                        self.handle,
                        data.as_ptr(),
                        data.len() as u32,
                        &mut written,
                        ptr::null_mut(),
                    )
                };
                if ok == 0 || written == 0 {
                    return Err(());
                }
                data = &data[written as usize..];
            }
            Ok(())
        }

        /// Fills `buf`. `false` when nothing came in time.
        pub fn fill(&mut self, buf: &mut [u8], timeout: Duration) -> Result<bool, ()> {
            let start = std::time::Instant::now();
            let mut got = 0usize;
            while got < buf.len() {
                let mut avail = 0u32;
                let peeked = unsafe {
                    PeekNamedPipe(
                        self.handle,
                        ptr::null_mut(),
                        0,
                        ptr::null_mut(),
                        &mut avail,
                        ptr::null_mut(),
                    )
                };
                if peeked == 0 {
                    return Err(());
                }
                if avail > 0 {
                    let mut read = 0u32;
                    let want = ((buf.len() - got) as u32).min(avail);
                    let ok = unsafe {
                        ReadFile(
                            self.handle,
                            buf[got..].as_mut_ptr(),
                            want,
                            &mut read,
                            ptr::null_mut(),
                        )
                    };
                    if ok == 0 || read == 0 {
                        return Err(());
                    }
                    got += read as usize;
                    continue;
                }
                if start.elapsed() > timeout {
                    return if got == 0 { Ok(false) } else { Err(()) };
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Ok(true)
        }

        pub fn is_connected(&mut self) -> bool {
            let mut avail = 0u32;
            let ok = unsafe {
                PeekNamedPipe(
                    self.handle,
                    ptr::null_mut(),
                    0,
                    ptr::null_mut(),
                    &mut avail,
                    ptr::null_mut(),
                )
            };
            ok != 0
        }

        pub fn drain_available(&mut self) {
            while self.is_connected() {
                let mut avail = 0u32;
                let ok = unsafe {
                    PeekNamedPipe(
                        self.handle,
                        ptr::null_mut(),
                        0,
                        ptr::null_mut(),
                        &mut avail,
                        ptr::null_mut(),
                    )
                };
                if ok == 0 || avail == 0 {
                    return;
                }
                let mut buf = [0u8; 2048];
                let mut read = 0u32;
                let ok = unsafe {
                    ReadFile(
                        self.handle,
                        buf.as_mut_ptr(),
                        buf.len() as u32,
                        &mut read,
                        ptr::null_mut(),
                    )
                };
                if ok == 0 || read == 0 {
                    return;
                }
            }
        }
    }

    fn open_pipe(index: usize) -> Option<Pipe> {
        let path: Vec<u16> = format!("\\\\.\\pipe\\discord-ipc-{index}")
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let handle = unsafe {
            CreateFileW(
                path.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                ptr::null_mut(),
                OPEN_EXISTING,
                0,
                ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE || handle.is_null() {
            None
        } else {
            Some(Pipe { handle })
        }
    }

    pub fn pipes() -> impl Iterator<Item = Pipe> {
        (0..10).filter_map(open_pipe)
    }
}

#[cfg(unix)]
mod imp {
    use std::io::{ErrorKind, Read, Write};
    use std::os::unix::net::UnixStream;
    use std::path::PathBuf;
    use std::time::Duration;

    pub struct Pipe {
        pub stream: UnixStream,
    }

    impl Pipe {
        pub fn write_frame(&mut self, op: u32, payload: &[u8]) -> Result<(), ()> {
            let _ = self.stream.set_write_timeout(Some(Duration::from_secs(2)));
            self.stream.write_all(&super::frame(op, payload)).map_err(|_| ())
        }

        /// Fills `buf`. `false` when nothing came in time.
        pub fn fill(&mut self, buf: &mut [u8], timeout: Duration) -> Result<bool, ()> {
            let _ = self
                .stream
                .set_read_timeout(Some(timeout.max(Duration::from_millis(10))));
            let mut got = 0;
            while got < buf.len() {
                match self.stream.read(&mut buf[got..]) {
                    Ok(0) => return Err(()),
                    Ok(n) => got += n,
                    Err(e) if e.kind() == ErrorKind::Interrupted => {}
                    Err(e)
                        if got == 0
                            && matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
                    {
                        return Ok(false)
                    }
                    Err(_) => return Err(()),
                }
            }
            Ok(true)
        }

        pub fn is_connected(&mut self) -> bool {
            if self.stream.set_nonblocking(true).is_err() {
                return false;
            }
            let mut probe = [0u8; 1];
            let alive = match self.stream.read(&mut probe) {
                Ok(0) => false,
                Ok(_) => true,
                Err(e) if e.kind() == ErrorKind::WouldBlock => true,
                Err(_) => false,
            };
            let _ = self.stream.set_nonblocking(false);
            alive
        }

        pub fn drain_available(&mut self) {
            if self.stream.set_nonblocking(true).is_err() {
                return;
            }
            let mut buf = [0u8; 2048];
            loop {
                match self.stream.read(&mut buf) {
                    Ok(0) => break,
                    Ok(_) => continue,
                    Err(_) => break,
                }
            }
            let _ = self.stream.set_nonblocking(false);
        }
    }

    fn socket_paths(index: usize) -> Vec<PathBuf> {
        let name = format!("discord-ipc-{index}");
        let mut dirs: Vec<PathBuf> = Vec::new();
        for key in ["XDG_RUNTIME_DIR", "TMPDIR"] {
            if let Some(dir) = std::env::var_os(key).filter(|v| !v.is_empty()) {
                dirs.push(PathBuf::from(&dir));
                dirs.push(
                    PathBuf::from(&dir)
                        .join("app")
                        .join("com.discordapp.Discord"),
                );
                dirs.push(PathBuf::from(&dir).join("snap.discord"));
            }
        }
        if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
            let support = PathBuf::from(home)
                .join("Library")
                .join("Application Support");
            for app in ["discord", "discordcanary", "discordptb"] {
                dirs.push(support.join(app));
            }
        }
        dirs.push(PathBuf::from("/tmp"));
        dirs.sort();
        dirs.dedup();
        dirs.into_iter().map(|d| d.join(&name)).collect()
    }

    pub fn pipes() -> impl Iterator<Item = Pipe> {
        (0..10)
            .flat_map(socket_paths)
            .filter_map(|path| UnixStream::connect(path).ok())
            .map(|stream| Pipe { stream })
    }
}

#[cfg(not(any(windows, unix)))]
mod imp {
    use std::time::Duration;

    pub struct Pipe;

    impl Pipe {
        pub fn write_frame(&mut self, _op: u32, _payload: &[u8]) -> Result<(), ()> {
            Err(())
        }
        pub fn is_connected(&mut self) -> bool {
            false
        }
        pub fn fill(&mut self, _buf: &mut [u8], _timeout: Duration) -> Result<bool, ()> {
            Err(())
        }
        pub fn drain_available(&mut self) {}
    }

    pub fn pipes() -> impl Iterator<Item = Pipe> {
        std::iter::empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_client_id() {
        assert!(valid_client_id("302050872383242240"));
        assert!(valid_client_id("123456789012345678"));
        assert!(!valid_client_id("12345"));
        assert!(!valid_client_id("PASTE_DISCORD_APP_CLIENT_ID"));
        assert!(!valid_client_id("30205087238324224a"));
        assert!(!valid_client_id(""));
    }

    #[test]
    fn built_in_application_id_is_valid() {
        assert_eq!(DEFAULT_CLIENT_ID, "1583970475883626640");
        assert!(valid_client_id(DEFAULT_CLIENT_ID));
    }

    #[test]
    fn activity_payload_shape() {
        let act = DiscordActivity {
            details: "Song".into(),
            state: "Artist".into(),
            start_timestamp: Some(123),
            ..Default::default()
        };
        let v = activity_json(&act, Some("logo"));
        assert_eq!(v["type"], 2);
        assert_eq!(v["details"], "Song");
        assert_eq!(v["state"], "Artist");
        assert_eq!(v["timestamps"]["start"], 123);
        assert_eq!(v["assets"]["large_image"], "logo");
        let payload = set_activity_json(42, Some(&act), None, 7);
        assert_eq!(payload["cmd"], "SET_ACTIVITY");
        assert_eq!(payload["args"]["pid"], 42);
        assert_eq!(payload["nonce"], "rustify-7");
        assert_eq!(
            accepted(&json!({"cmd":"SET_ACTIVITY","nonce":"rustify-7"}), &payload),
            Some(true)
        );
        assert_eq!(
            accepted(
                &json!({"cmd":"SET_ACTIVITY","evt":"ERROR","nonce":"rustify-7"}),
                &payload
            ),
            Some(false)
        );
        assert_eq!(accepted(&json!({"nonce":"other"}), &payload), None);
        let clear = set_activity_json(42, None, None, 8);
        assert!(clear["args"]["activity"].is_null());
    }

    #[test]
    fn listening_activity() {
        let track = Track {
            uri: "spotify:track:0123456789abcdefghijkL".into(),
            title: "Test track".into(),
            artist_names: "Artist".into(),
            art: crate::catalog::ImageSet {
                sources: vec![crate::catalog::ImageSource {
                    url: "https://i.scdn.co/image/abc123".into(),
                    ..Default::default()
                }],
            },
            album: Some(crate::catalog::AlbumRef {
                uri: "spotify:album:0123456789abcdefghijkL".into(),
                name: "Test album".into(),
            }),
            ..Default::default()
        };
        let activity = DiscordActivity::for_track(&track, 25_000, 180_000);
        let json = activity_json(&activity, None);
        assert_eq!(
            json["assets"]["large_image"],
            "https://i.scdn.co/image/abc123"
        );
        assert!(json["assets"].get("small_image").is_none());
        assert!(json["assets"].get("large_text").is_none());
        assert_eq!(
            json["buttons"],
            json!([{"label": "GitHub", "url": "https://github.com/Davidonchik/rustify"}])
        );
        assert_eq!(
            json["details_url"],
            "https://open.spotify.com/track/0123456789abcdefghijkL"
        );
        assert_eq!(json["assets"]["large_url"], json["details_url"]);
        assert_eq!(
            activity.end_timestamp.unwrap() - activity.start_timestamp.unwrap(),
            180
        );
        let long_tail = DiscordActivity::for_track(&track, 25_000, 180_900);
        assert_eq!(long_tail.end_timestamp.unwrap() - long_tail.start_timestamp.unwrap(), 180);
        assert_eq!(json["state"], "Artist");
        let local = Track {
            uri: "spotify:local:private".into(),
            ..track
        };
        let local = activity_json(&DiscordActivity::for_track(&local, 0, 0), None);
        assert_eq!(local["buttons"], json["buttons"]);
        assert!(local.get("details_url").is_none());
        assert!(local["assets"].get("large_url").is_none());
        assert_eq!(local["assets"]["large_image"], RUSTIFY_LOGO);
        assert!(public_link("spotify:episode:0123456789abcdefghijkL").is_some());
        assert!(public_link("spotify:track:0123456789abcdefghijkL?token").is_none());
        assert!(ready(br#"{"evt":"READY"}"#));
        assert!(!ready(br#"{"evt":"ERROR","data":"READY"}"#));
    }

    #[test]
    #[ignore = "briefly sets and clears a diagnostic activity in Discord desktop"]
    fn live_discord_application() {
        let mut pipe = connect(DEFAULT_CLIENT_ID, &mut || false).expect("Discord READY");
        let mut nonce = 1;
        let mut activity = DiscordActivity::now("Rustify", "Rich Presence");
        activity.end_timestamp = activity.start_timestamp.map(|s| s + 60);
        activity.link = Some("https://open.spotify.com/".into());
        let reply = send_activity(&mut pipe, pid(), Some(&activity), None, &mut nonce);
        let cleared = send_activity(&mut pipe, pid(), None, None, &mut nonce);
        let data = &reply.expect("SET_ACTIVITY rejected")["data"];
        assert!(cleared.is_ok(), "clear rejected");
        assert_eq!(data["application_id"], DEFAULT_CLIENT_ID);
        assert_eq!(data["type"], 2);
        assert!(data["assets"]["large_image"].is_string());
        let start = data["timestamps"]["start"].as_u64().unwrap();
        let end = data["timestamps"]["end"].as_u64().unwrap();
        assert!(matches!(end - start, 60 | 60_000));
        assert_eq!(data["buttons"], json!(["GitHub"]));
        if let Some(urls) = data["metadata"].get("button_urls") {
            assert_eq!(urls, &json!([GITHUB_URL]));
        }
    }

    #[test]
    fn texts_keep_to_what_discord_takes() {
        assert_eq!(text_field(&"я".repeat(200)).unwrap().chars().count(), 128);
        assert_eq!(text_field(&"🎵".repeat(100)).unwrap().chars().count(), 64);
        assert_eq!(text_field("X").unwrap().encode_utf16().count(), 2);
        assert_eq!(text_field("🎵").as_deref(), Some("🎵"));
        assert_eq!(text_field(" "), None);
        let json = activity_json(&DiscordActivity::now("", "X"), None);
        assert!(json.get("details").is_none());
    }

    #[cfg(unix)]
    #[test]
    fn a_connection_waits_for_its_turn() {
        use std::os::unix::net::UnixStream;
        let pipe = |answer: Option<(u64, &'static str)>| {
            let (stream, discord) = UnixStream::pair().unwrap();
            let mut discord = imp::Pipe { stream: discord };
            thread::spawn(move || {
                discord.read_frame(Duration::from_secs(5)).unwrap().unwrap();
                if let Some((after, evt)) = answer {
                    thread::sleep(Duration::from_millis(after));
                    let _ = discord.write_frame(1, json!({ "evt": evt }).to_string().as_bytes());
                    let _ = discord.read_frame(Duration::from_secs(5));
                }
            });
            imp::Pipe { stream }
        };
        let start = Instant::now();
        let mut stop = || false;
        // One hangs up, one refuses, one answers when others would have given up.
        let pipes = [pipe(None), pipe(Some((0, "ERROR"))), pipe(Some((2600, "READY")))];
        assert!(handshake(pipes.into_iter(), "1", &mut stop).is_some());
        assert!(start.elapsed() >= Duration::from_millis(2600));
        // Nobody is left to wait for.
        assert!(handshake([pipe(None)].into_iter(), "1", &mut stop).is_none());
        assert!(handshake([pipe(Some((9000, "READY")))].into_iter(), "1", &mut || true).is_none());
        assert!(start.elapsed() < Duration::from_secs(8));
    }
}
