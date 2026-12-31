//! Output through the PulseAudio protocol, which PulseAudio and PipeWire both serve.
//!
//! A sound server knows every device once, Bluetooth included, and shows the stream under the
//! name of the app, which is how mixers, visualizers and widgets find it.
use futures::{executor::block_on, FutureExt};
use pulseaudio::protocol::{
    stream::{BufferAttr, StreamFlags},
    ChannelMap, PlaybackStreamParams, Prop, Props, SampleFormat, SampleSpec,
};
use pulseaudio::{Client, PlaybackSource, PlaybackStream};
use std::ffi::CString;
use std::os::unix::net::UnixStream;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::thread;
use std::time::Duration;

/// Starts the id of every device of the server. The name of its sink follows.
pub const SCHEME: &str = "pulseaudio:";
pub const CHANNELS: u16 = 2;
/// Time from here to the speakers. PipeWire keeps half of what is above 40 ms for itself and asks
/// for more once 20 ms are gone, so 80 of these are left to bridge a busy desktop. Pause and volume
/// still feel immediate.
pub const BUFFER: Duration = Duration::from_millis(160);

/// Connects to the sound server. `None` without one, and then ALSA has to do.
pub fn connect() -> Option<Client> {
    greet(UnixStream::connect(pulseaudio::socket_path_from_env()?).ok()?)
}

fn greet(socket: UnixStream) -> Option<Client> {
    // The greeting blocks, and a server that hangs must not take the player with it.
    socket.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
    let cookie = pulseaudio::cookie_path_from_env().and_then(|path| std::fs::read(path).ok());
    Client::new_unix(c"Rustify", socket, cookie).ok()
}

/// Id and name of every device.
pub fn outputs(server: &Client) -> Vec<(String, String)> {
    // shortcut: a device that is being set up right now makes the whole reply unreadable, so the
    // list stays empty until it is refreshed. Gone once pulseaudio-rs#16 is fixed in a release.
    let sinks = block_on(server.list_sinks()).unwrap_or_default();
    sinks
        .into_iter()
        .map(|sink| {
            let label = sink.description.as_ref().unwrap_or(&sink.name);
            (
                format!("{SCHEME}{}", sink.name.to_string_lossy()),
                label.to_string_lossy().into_owned(),
            )
        })
        .collect()
}

fn text(s: &str) -> CString {
    CString::new(s.replace('\0', "")).unwrap_or_default()
}

/// What the desktop gets to know about a stream that plays `title`.
fn props(title: &str) -> Props {
    let binary = std::env::current_exe().ok();
    let binary = binary.as_deref().and_then(|p| p.file_name()?.to_str());
    let mut props = Props::new();
    for (key, value) in [
        (Prop::ApplicationId, "rustify"),
        (Prop::ApplicationIconName, "rustify"),
        (Prop::ApplicationVersion, env!("CARGO_PKG_VERSION")),
        (Prop::ApplicationProcessBinary, binary.unwrap_or("Rustify")),
        (Prop::MediaRole, "music"),
        (Prop::MediaName, title),
    ] {
        props.set(key, text(value));
    }
    props
}

/// Writes whole frames only. The rest of a request waits for the next one: a part of a frame would
/// put everything after it out of step, which is noise until the stream ends.
struct Frames {
    fill: Box<dyn FnMut(&mut [f32]) + Send>,
    samples: Vec<f32>,
}
impl PlaybackSource for Frames {
    fn poll_read(mut self: Pin<&mut Self>, _: &mut Context<'_>, out: &mut [u8]) -> Poll<usize> {
        let count = out.len() / (4 * CHANNELS as usize) * CHANNELS as usize;
        if count == 0 {
            return Poll::Pending;
        }
        let Self { fill, samples } = &mut *self;
        samples.resize(count, 0.);
        fill(samples);
        for (bytes, sample) in out.chunks_exact_mut(4).zip(samples) {
            bytes.copy_from_slice(&sample.to_le_bytes());
        }
        Poll::Ready(count * 4)
    }
}

/// A stream that plays until it is dropped.
pub struct Stream(PlaybackStream);

/// Plays what `fill` writes on `sink`, or on the default device and wherever that moves.
pub fn play(
    server: &Client,
    sink: Option<&str>,
    rate: u32,
    title: &str,
    fill: impl FnMut(&mut [f32]) + Send + 'static,
) -> Result<Stream, String> {
    let sample_spec = SampleSpec {
        format: SampleFormat::Float32Le,
        channels: CHANNELS as u8,
        sample_rate: rate,
    };
    let frames = rate as u128 * BUFFER.as_millis() / 1000;
    let params = PlaybackStreamParams {
        sample_spec,
        channel_map: ChannelMap::stereo(),
        sink_name: sink.map(text),
        buffer_attr: BufferAttr {
            target_length: frames as u32 * CHANNELS as u32 * 4,
            ..Default::default()
        },
        flags: StreamFlags {
            adjust_latency: true,
            ..Default::default()
        },
        props: props(title),
        ..Default::default()
    };
    let source = Frames { fill: Box::new(fill), samples: Vec::new() };
    block_on(server.create_playback_stream(params, source))
        .map(Stream)
        .map_err(|e| format!("sound server: {e}"))
}

impl Stream {
    /// The server is gone, as after a restart of PipeWire, and nothing will be heard any more.
    pub fn is_lost(&self) -> bool {
        self.0.source_eof().now_or_never().is_some()
    }
}

impl Drop for Stream {
    /// The server still holds the end of the track, or of the fade that hides a cut. It gets the
    /// time to play that before the stream goes.
    fn drop(&mut self) {
        let stream = self.0.clone();
        let _ = stream.drain().now_or_never();
        thread::spawn(move || {
            thread::sleep(BUFFER * 3);
            drop(stream);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pulseaudio::protocol::*;
    use std::io::BufReader;
    use std::time::Instant;

    #[test]
    fn a_request_for_half_a_frame_waits() {
        let mut source = Frames { fill: Box::new(|out| out.fill(0.5)), samples: Vec::new() };
        let mut read = |len: usize| {
            let mut out = vec![9; len];
            let mut cx = Context::from_waker(futures::task::noop_waker_ref());
            (Pin::new(&mut source).poll_read(&mut cx, &mut out), out)
        };
        let half = 0.5f32.to_le_bytes();
        let (written, out) = read(18);
        assert_eq!(written, Poll::Ready(16));
        assert_eq!(out, [half, half, half, half].concat().into_iter().chain([9, 9]).collect::<Vec<_>>());
        assert_eq!(read(2).0, Poll::Pending, "0 would end the stream");
        assert_eq!(read(8).0, Poll::Ready(8));
    }

    #[test]
    fn the_desktop_learns_who_plays_what_and_where() {
        let (ours, theirs) = UnixStream::pair().unwrap();
        // A sound server that takes one stream and then goes away.
        let asked = thread::spawn(move || {
            let mut socket = BufReader::new(theirs);
            let (seq, _) = read_command_message(&mut socket, MAX_VERSION).unwrap();
            let hello = AuthReply {
                version: MAX_VERSION,
                use_memfd: false,
                use_shm: false,
            };
            write_reply_message(socket.get_mut(), seq, &hello, MAX_VERSION).unwrap();
            let (seq, name) = read_command_message(&mut socket, MAX_VERSION).unwrap();
            let named = SetClientNameReply { client_id: 1 };
            write_reply_message(socket.get_mut(), seq, &named, MAX_VERSION).unwrap();
            let (seq, stream) = read_command_message(&mut socket, MAX_VERSION).unwrap();
            let created = CreatePlaybackStreamReply::default();
            write_reply_message(socket.get_mut(), seq, &created, MAX_VERSION).unwrap();
            (name, stream)
        });
        let server = greet(ours).unwrap();
        let stream = play(
            &server,
            Some("phones"),
            44_100,
            "Vera Lund - Low Sun",
            |_| (),
        )
        .unwrap();
        let (Command::SetClientName(app), Command::CreatePlaybackStream(params)) =
            asked.join().unwrap()
        else {
            panic!("the client asked for something else")
        };
        for (props, key, value) in [
            (&app, Prop::ApplicationName, "Rustify"),
            (&params.props, Prop::ApplicationIconName, "rustify"),
            (&params.props, Prop::MediaRole, "music"),
            (&params.props, Prop::MediaName, "Vera Lund - Low Sun"),
        ] {
            assert_eq!(
                props.get(key),
                Some(text(value).as_bytes_with_nul()),
                "{key:?}"
            );
        }
        assert_eq!(params.sink_name, Some(text("phones")));
        assert_eq!(params.buffer_attr.target_length, 44_100 * 160 / 1000 * 8);
        let start = Instant::now();
        while !stream.is_lost() {
            assert!(
                start.elapsed().as_secs() < 5,
                "nobody noticed that the server is gone"
            );
            thread::sleep(Duration::from_millis(5));
        }
    }
}
