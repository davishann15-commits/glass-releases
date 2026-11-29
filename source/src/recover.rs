//! Getting playback on this device going again after it stopped for a reason that
//! isn't the song: the connection to Spotify closed (Spotify closes it every few
//! hours; a network change or a sleep ends it too), a song couldn't be fetched, or a
//! Play got no answer.
//!
//! The rule, for both apps: a new engine carries on with the same song from where it
//! was, by itself, a couple of times in a row. If that doesn't hold either, playback
//! stays paused and says so, and the next Play starts over. Nothing is skipped and
//! no song is called unavailable because of it.

use serde_json::{Value, json};
use std::time::{Duration, Instant, SystemTime};

/// How long what was playing waits for a new engine before it's let go (the network
/// may be away for a while; music starting by itself much later is a surprise).
pub const RESUME_WITHIN: Duration = Duration::from_secs(300);
/// The same for a Play the user asked for while the engine couldn't start.
pub const PLAY_WITHIN: Duration = Duration::from_secs(20);
/// How long the engine has to show that a Play took (a song loading, playing, or
/// refused). The engine reports nothing when a Play fails on the way to the player:
/// a playlist that couldn't be read, a device that never finished connecting.
pub const ANSWER_WITHIN: Duration = Duration::from_secs(20);
/// Failures this close together are the same trouble.
const SAME_TROUBLE: Duration = Duration::from_secs(60);
/// How many times in a row playback is picked up again by itself.
const TRIES: u32 = 2;

/// A point in time by the clock on the wall. `Instant` stands still while the
/// computer sleeps (and a phone, while it's locked with the app suspended): what was
/// playing last night would count as lost a moment ago, and start playing by itself.
#[derive(Clone, Copy, Debug)]
pub struct Deadline(SystemTime);

impl Deadline {
    pub fn within(d: Duration) -> Self {
        Self(SystemTime::now() + d)
    }

    pub fn passed(&self) -> bool {
        SystemTime::now() > self.0
    }
}

/// Counts failures in a row.
#[derive(Default)]
pub struct Failures {
    count: u32,
    last: Option<Instant>,
}

impl Failures {
    /// Notes a failure. True while it's worth picking playback up again by itself.
    pub fn again(&mut self) -> bool {
        self.again_at(Instant::now())
    }

    fn again_at(&mut self, now: Instant) -> bool {
        if self.last.is_some_and(|at| now.duration_since(at) > SAME_TROUBLE) {
            self.count = 0;
        }
        self.last = Some(now);
        self.count += 1;
        self.count <= TRIES
    }
}

/// A Play whose answer the app is waiting for (see `ANSWER_WITHIN`).
pub struct Asked {
    pub body: Value,
    pub shuffle: Option<bool>,
    pub until: Instant,
}

impl Asked {
    pub fn new(body: &Value, shuffle: Option<bool>) -> Self {
        Self { body: body.clone(), shuffle, until: Instant::now() + ANSWER_WITHIN }
    }

    pub fn overdue(&self) -> bool {
        Instant::now() >= self.until
    }
}

/// The Play that carries on with `uri` at `position_ms`, in `context` when there is one.
pub fn resume_body(context: &str, uri: &str, position_ms: u64) -> Option<Value> {
    if uri.is_empty() {
        return None;
    }
    Some(if context.is_empty() { json!({ "uris": [uri], "position_ms": position_ms }) } else { json!({ "context_uri": context, "offset": { "uri": uri }, "position_ms": position_ms }) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picked_up_twice_in_a_row_then_left_paused() {
        let mut f = Failures::default();
        let t = Instant::now();
        assert!(f.again_at(t), "the first failure: reconnect and carry on");
        assert!(f.again_at(t + Duration::from_secs(10)), "and the second");
        assert!(!f.again_at(t + Duration::from_secs(20)), "a third right after: stay paused and say so");
        assert!(!f.again_at(t + Duration::from_secs(30)));
        // Trouble a while later is new trouble.
        assert!(f.again_at(t + Duration::from_secs(30) + SAME_TROUBLE + Duration::from_secs(1)));
    }

    #[test]
    fn failures_far_apart_are_each_picked_up() {
        let mut f = Failures::default();
        let t = Instant::now();
        for i in 0..10 {
            assert!(f.again_at(t + (SAME_TROUBLE + Duration::from_secs(5)) * i), "a connection Spotify closes every few hours never adds up");
        }
    }

    #[test]
    fn deadlines() {
        assert!(!Deadline::within(RESUME_WITHIN).passed());
        assert!(Deadline(SystemTime::now() - Duration::from_secs(1)).passed());
    }

    #[test]
    fn carrying_on_names_the_song_and_its_place() {
        assert_eq!(resume_body("spotify:playlist:p", "spotify:track:t", 61_000), Some(json!({ "context_uri": "spotify:playlist:p", "offset": { "uri": "spotify:track:t" }, "position_ms": 61_000 })));
        assert_eq!(resume_body("", "spotify:track:t", 5), Some(json!({ "uris": ["spotify:track:t"], "position_ms": 5 })));
        assert_eq!(resume_body("spotify:playlist:p", "", 5), None, "nothing was on");
    }
}
