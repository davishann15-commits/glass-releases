//! How often the volume of another device is sent. Spotify refuses the account for a while after too
//! many requests, so only the newest value goes out, a few times in a second, and it waits and tries
//! again when it is refused.
use std::time::Duration;
use tokio::time::Instant;

const GAP: Duration = Duration::from_millis(250);
/// The first wait after a refusal. Every further one is twice as long.
const WAIT: Duration = Duration::from_secs(3);
/// A value that is older than this may no longer be what the listener wants.
const LONGEST: Duration = Duration::from_secs(30);
const TRIES: u32 = 4;

pub struct Pace {
    held: Option<(String, u32)>,
    next: Instant,
    refused: u32,
}
impl Pace {
    pub fn new() -> Self {
        Self { held: None, next: Instant::now(), refused: 0 }
    }
    /// Takes the place of a value that has not been sent yet.
    pub fn set(&mut self, target: String, raw: u32) {
        self.held = Some((target, raw))
    }
    /// When the value that waits may go out.
    pub fn due(&self) -> Option<Instant> {
        self.held.as_ref().map(|_| self.next)
    }
    pub fn take(&mut self) -> Option<(String, u32)> {
        self.held.take()
    }
    pub fn sent(&mut self, now: Instant) {
        self.refused = 0;
        self.next = now + GAP
    }
    /// Spotify had too many requests, and may have said how long it wants none. Returns whether it is
    /// time to give up and tell the listener.
    pub fn refused(&mut self, now: Instant, value: (String, u32), after: Option<Duration>) -> bool {
        self.refused += 1;
        let wait = after.unwrap_or(WAIT * (1 << (self.refused - 1).min(4)));
        self.next = now + wait.clamp(Duration::from_secs(1), 2 * LONGEST);
        let over = self.refused >= TRIES || wait > LONGEST;
        if !over {
            self.held.get_or_insert(value);
        }
        over
    }
}

