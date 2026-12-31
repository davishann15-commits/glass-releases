//! Getting playback on this device going again after it stopped for a reason that
//! isn't the song: the connection to Spotify closed (Spotify closes it every few
//! hours; a network change or a sleep ends it too), a song couldn't be fetched, or a
//! Play got no answer.
//!
//! The rule, for both apps: a new engine carries on with the same song from where it
//! was, by itself, a couple of times in a row. If that doesn't hold either, playback
//! stays paused and says so, and the next Play starts over. Nothing is skipped and
//! no song is called unavailable because of it.
//!
//! And what to make of Spotify refusing a song's key (`Keys`): that isn't cured by a
//! new engine, and asking again at once is what keeps a passing refusal going.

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
/// How long a Play waits for another device to play on, when this one can't (see
/// `Refusal::Account`): time to open the Spotify app and come back.
pub const OTHER_DEVICE_WITHIN: Duration = Duration::from_secs(120);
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

/// Not heard from for this long, a connection to Spotify is taken for dead: Spotify
/// asks after its clients about once a minute and lets go of one that doesn't answer,
/// and iOS closes the connections of an app it has suspended.
pub const DEAD_AFTER: Duration = Duration::from_secs(60);

/// Notices that the app stood still: the device slept, or (a phone) iOS suspended the
/// app. Nothing tells the app so, its connections least of all, and what it timed with
/// `Instant` has either not moved or run out all at once.
pub struct Pulse {
    wall: SystemTime,
    awake: Instant,
}

/// The time between two beats of a `Pulse`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Gap {
    /// How much of it the device was awake (what `Instant`s have moved on by).
    pub awake: Duration,
    /// And how much it was asleep.
    pub asleep: Duration,
}

impl Gap {
    #[cfg_attr(not(glass_mobile), allow(dead_code))]
    pub fn total(&self) -> Duration {
        self.awake + self.asleep
    }
}

impl Default for Pulse {
    fn default() -> Self {
        Self { wall: SystemTime::now(), awake: Instant::now() }
    }
}

impl Pulse {
    /// The time since the last beat.
    pub fn beat(&mut self) -> Gap {
        self.beat_at(SystemTime::now(), Instant::now())
    }

    fn beat_at(&mut self, wall: SystemTime, awake: Instant) -> Gap {
        // (The clock set back counts as no time at all.)
        let total = wall.duration_since(self.wall).unwrap_or_default();
        let up = awake.saturating_duration_since(self.awake);
        *self = Self { wall, awake };
        Gap { awake: up, asleep: total.saturating_sub(up) }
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

/// How many Plays in a row Spotify may refuse the key for, on an account it has given
/// keys to, before that counts as how it treats the account.
const REFUSALS: u32 = 3;

/// What Spotify refusing a song's key means.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Refusal {
    /// A passing one: Spotify holds keys back for a while from an account that asked
    /// for many in a short time. Playback stays paused and says so; the next Play
    /// asks again.
    ForNow,
    /// Spotify gives this account no keys: nothing of Spotify's can play in Glass
    /// itself. (Since late 2025 Spotify has been ending, account by account, the way
    /// of playing that Glass's own player uses; it has said so, and that accounts cut
    /// off aren't let back in.) Songs play on another of the account's devices
    /// instead, with Glass as its remote.
    Account,
}

/// Tells the two apart, by what the account has been given.
#[derive(Default)]
pub struct Keys {
    refused: u32,
}

impl Keys {
    /// A Play here was refused its key. `granted`: Spotify has given this account a
    /// key, since the app started (the player has then already waited and asked
    /// again, twice, before reporting it) or, as the app remembers, before that.
    pub fn refused(&mut self, granted: bool) -> Refusal {
        self.refused += 1;
        if granted && self.refused < REFUSALS { Refusal::ForNow } else { Refusal::Account }
    }

    /// A song of Spotify's played here.
    pub fn played(&mut self) {
        self.refused = 0;
    }
}

/// What this device is, for `other_device`: the kinds of device the Spotify app next to
/// Glass is listed as; this device's name, where that app goes by it too (a computer's:
/// iOS keeps a phone's name from apps); and whether the only device of its kind may be
/// taken for that app when no name can tell (a phone or tablet whose Spotify app is
/// listed is most likely the one in the listener's hand; a computer may be anywhere).
pub struct Here<'a> {
    pub kinds: &'a [&'a str],
    pub name: Option<&'a str>,
    pub lone: bool,
}

/// A player like Glass's own (Spotify's apps and speakers name their brand; librespot
/// doesn't): an account Spotify gives no keys can't play on it either.
pub fn like_glass(device: &Value) -> bool {
    device["brand"].as_str() == Some("")
}

/// The device to play on when this one can't (see `Refusal::Account`), out of Spotify's
/// list of the account's devices. The one picked in Devices (`chosen`) while it's
/// listed. Else the Spotify app next to Glass, as far as that can be told (`here`): of
/// the devices of this one's kind, the active one, or the one with this device's name,
/// or the only one where that's sign enough. Never a guess between several, and never
/// a speaker, a TV or a computer nobody picked: music starting in another room is a
/// bad surprise. Never `own` (this app's device, which Spotify lists for a while after
/// it's gone), `asleep` (one that's listed but just didn't take a Play: a phone's
/// Spotify app that the system has put to sleep), one that can't be controlled or
/// can't play, or (unless picked) another player like Glass. Its id and name.
pub fn other_device(devices: &Value, own: Option<&str>, chosen: Option<&str>, asleep: Option<&str>, here: &Here) -> Option<(String, String)> {
    let usable = |d: &&Value| {
        let id = d["id"].as_str().unwrap_or("");
        !id.is_empty() && Some(id) != own && Some(id) != asleep && d["is_restricted"].as_bool() != Some(true) && d["can_play"].as_bool() != Some(false) && d["is_offline"].as_bool() != Some(true)
    };
    let plain = |name: &str| name.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect::<String>();
    let all: Vec<&Value> = devices["devices"].as_array().map(|a| a.iter().filter(usable).collect()).unwrap_or_default();
    let like_this: Vec<&Value> = all.iter().copied().filter(|d| here.kinds.contains(&d["type"].as_str().unwrap_or("")) && !like_glass(d)).collect();
    let named = || {
        let name = plain(here.name?);
        let mut same = like_this.iter().filter(|d| !name.is_empty() && plain(d["name"].as_str().unwrap_or("")) == name);
        same.next().filter(|_| same.next().is_none())
    };
    let pick = all
        .iter()
        .find(|d| chosen.is_some() && d["id"].as_str() == chosen)
        .or_else(|| like_this.iter().find(|d| d["is_active"].as_bool() == Some(true)))
        .or_else(named)
        .or_else(|| like_this.first().filter(|_| here.lone && like_this.len() == 1))?;
    Some((pick["id"].as_str()?.to_string(), pick["name"].as_str().unwrap_or("another device").to_string()))
}

/// How long another device has to start a Play sent to it (see `Sent`).
pub const STARTS_WITHIN: Duration = Duration::from_secs(8);

/// A Play sent to another device, for an account that plays elsewhere, until Spotify's
/// player state shows that device playing. One that's listed but whose app is asleep
/// (the Spotify app on a phone, a while after it was paused) takes the command and
/// does nothing, and Spotify reports no error.
pub struct Sent {
    pub device: String,
    pub body: Value,
    pub shuffle: Option<bool>,
    pub until: Instant,
}

impl Sent {
    pub fn new(device: &str, body: &Value, shuffle: Option<bool>) -> Self {
        Self { device: device.to_string(), body: body.clone(), shuffle, until: Instant::now() + STARTS_WITHIN }
    }

    /// Whether Spotify's player state shows the device playing.
    pub fn started(&self, state: &Value) -> bool {
        state["device"]["id"].as_str() == Some(&self.device) && state["is_playing"].as_bool() == Some(true)
    }

    pub fn overdue(&self) -> bool {
        Instant::now() >= self.until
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

/// `uri` as a context that can be played again, or "". Songs played as a plain list, and
/// from a search, are given a placeholder: Spotify answers 400 when asked for it, so
/// carrying on "in" it played nothing at all (a reconnect, or Play after a long pause).
pub fn context(uri: &str) -> &str {
    if ["spotify:web-api", "spotify:search"].iter().any(|p| uri.starts_with(p)) { "" } else { uri }
}

/// The songs a Play lists, when it's one of a list rather than of a playlist or album.
pub fn songs(body: &Value) -> Vec<String> {
    body["uris"].as_array().map(|a| a.iter().filter_map(|u| u.as_str().map(str::to_string)).collect()).unwrap_or_default()
}

/// `body`, or only the song it starts with when that has failed more than once: maybe
/// it's the playlist or list around it that can't be opened.
pub fn simpler(body: Value, failures: &Failures) -> Value {
    let song = body["offset"]["uri"].as_str().or_else(|| body["uris"].get(body["offset"]["position"].as_u64().unwrap_or(0) as usize).and_then(Value::as_str));
    match song {
        Some(song) if failures.count > 1 => json!({ "uris": [song], "position_ms": body["position_ms"].as_u64().unwrap_or(0) }),
        _ => body,
    }
}

/// The Play that carries on with `uri` at `position_ms`: in `context` when there is one,
/// or among the songs it was played with (`list`, see `songs`).
pub fn resume_body(context: &str, list: &[String], uri: &str, position_ms: u64) -> Option<Value> {
    if uri.is_empty() {
        return None;
    }
    let context = self::context(context);
    if context.is_empty()
        && list.len() > 1
        && let Some(i) = list.iter().position(|u| u == uri)
    {
        return Some(json!({ "uris": list, "offset": { "position": i }, "position_ms": position_ms }));
    }
    Some(if context.is_empty() { json!({ "uris": [uri], "position_ms": position_ms }) } else { json!({ "context_uri": context, "offset": { "uri": uri }, "position_ms": position_ms }) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_play_sent_to_another_device_has_started_when_that_device_plays() {
        let sent = Sent::new("phone", &json!({ "uris": ["spotify:track:a"] }), None);
        assert!(!sent.overdue());
        assert!(!sent.started(&Value::Null), "nothing is playing anywhere");
        assert!(!sent.started(&json!({ "device": { "id": "phone" }, "is_playing": false })), "it's the active device, still paused: its app is asleep");
        assert!(!sent.started(&json!({ "device": { "id": "speaker" }, "is_playing": true })), "another device plays");
        assert!(sent.started(&json!({ "device": { "id": "phone" }, "is_playing": true })));
        let late = Sent { until: Instant::now(), ..sent };
        assert!(late.overdue());
    }

    #[test]
    fn a_pulse_tells_sleep_from_waiting() {
        let (wall, awake) = (SystemTime::now(), Instant::now());
        let s = Duration::from_secs;
        let mut p = Pulse { wall, awake };
        assert_eq!(p.beat_at(wall + s(30), awake + s(30)), Gap { awake: s(30), asleep: s(0) }, "a quiet half minute");
        // Eight hours in a pocket: the phone woke up now and then, two minutes in all.
        let gap = p.beat_at(wall + s(30 + 8 * 3600), awake + s(150));
        assert_eq!(gap, Gap { awake: s(120), asleep: s(8 * 3600 - 120) });
        assert_eq!(gap.total(), s(8 * 3600));
        // The clock set back an hour is no time at all.
        assert_eq!(p.beat_at(wall, awake + s(151)).total(), s(1));
        assert_eq!(p.beat_at(wall + s(5), awake + s(156)).total(), s(5), "and it goes on from there");
    }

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
    fn a_refused_key_on_an_account_that_gets_keys_is_for_now() {
        let mut k = Keys::default();
        assert_eq!(k.refused(true), Refusal::ForNow);
        assert_eq!(k.refused(true), Refusal::ForNow);
        assert_eq!(k.refused(true), Refusal::Account, "three Plays in a row, each after waiting: it isn't passing");
        // A song that played in between starts the count again.
        let mut k = Keys::default();
        for _ in 0..10 {
            assert_eq!(k.refused(true), Refusal::ForNow);
            assert_eq!(k.refused(true), Refusal::ForNow);
            k.played();
        }
    }

    #[test]
    fn an_account_that_was_never_given_a_key_is_told_at_once() {
        assert_eq!(Keys::default().refused(false), Refusal::Account, "not a song a second through the whole queue");
    }

    #[test]
    fn the_other_device_to_play_on() {
        let d = |id: &str, kind: &str, active: bool| json!({ "id": id, "name": format!("{id} name"), "type": kind, "is_active": active, "brand": "spotify" });
        let phone = Here { kinds: &["Smartphone", "Tablet"], name: None, lone: true };
        let computer = |name: &'static str| Here { kinds: &["Computer"], name: Some(name), lone: false };
        let list = json!({ "devices": [d("glass", "Smartphone", false), d("speaker", "Speaker", true), d("phone", "Smartphone", false), d("mac", "Computer", false)] });
        assert_eq!(other_device(&list, Some("glass"), None, None, &phone), Some(("phone".into(), "phone name".into())), "the Spotify app on a phone, and never Glass's own device");
        assert_eq!(other_device(&list, Some("glass"), Some("speaker"), None, &phone).unwrap().0, "speaker", "the one picked in Devices comes first");
        assert_eq!(other_device(&list, Some("glass"), Some("gone"), None, &phone).unwrap().0, "phone", "unless it isn't there any more");
        let list = json!({ "devices": [d("glass", "Smartphone", false), d("old", "Smartphone", false), d("ipad", "Tablet", true)] });
        assert_eq!(other_device(&list, Some("glass"), None, None, &phone).unwrap().0, "ipad", "the active one of them");
        let list = json!({ "devices": [d("glass", "Smartphone", false), d("old", "Smartphone", false), d("ipad", "Tablet", false)] });
        assert_eq!(other_device(&list, Some("glass"), None, None, &phone), None, "no guessing between two");
        let list = json!({ "devices": [d("glass", "Smartphone", true), d("speaker", "Speaker", false), d("tv", "TV", true)] });
        assert_eq!(other_device(&list, Some("glass"), None, None, &phone), None, "music doesn't start on a speaker nobody picked");
        let list = json!({ "devices": [d("glass", "Smartphone", false), d("phone", "Smartphone", false)] });
        assert_eq!(other_device(&list, Some("glass"), None, Some("phone"), &phone), None, "a Spotify app that's asleep isn't sent the same Play again");
        assert_eq!(other_device(&list, Some("glass"), Some("phone"), Some("phone"), &phone), None, "picked or not");
        let mut locked = d("phone", "Smartphone", false);
        locked["is_restricted"] = json!(true);
        assert_eq!(other_device(&json!({ "devices": [locked] }), None, Some("phone"), None, &phone), None, "one that can't be controlled is no use");
        assert_eq!(other_device(&Value::Null, None, None, None, &phone), None);

        // A computer: only the Spotify app on this very one, which goes by its name.
        let mut mac = d("mac", "Computer", false);
        mac["name"] = json!("Sam\u{2019}s MacBook Pro");
        let list = json!({ "devices": [d("glass", "Computer", false), d("pc", "Computer", false), mac] });
        assert_eq!(other_device(&list, Some("glass"), None, None, &computer("Sam's MacBook Pro")).unwrap().0, "mac", "the Spotify app on this computer, however the apostrophe is written");
        assert_eq!(other_device(&list, Some("glass"), None, None, &computer("Another Mac")), None, "not a computer in another room");
        let list = json!({ "devices": [d("glass", "Computer", false), d("pc", "Computer", false)] });
        assert_eq!(other_device(&list, Some("glass"), None, None, &computer("Sam's MacBook Pro")), None, "even when it's the only other one");
        assert_eq!(other_device(&list, Some("glass"), Some("pc"), None, &computer("Sam's MacBook Pro")).unwrap().0, "pc", "unless it was picked");
        let list = json!({ "devices": [d("glass", "Computer", false), d("pc", "Computer", true)] });
        assert_eq!(other_device(&list, Some("glass"), None, None, &computer("Sam's MacBook Pro")).unwrap().0, "pc", "or is where the music already is");

        // Another Glass can't play for this account either.
        let mut glass2 = d("glass2", "Tablet", true);
        glass2["brand"] = json!("");
        let list = json!({ "devices": [d("glass", "Smartphone", false), glass2.clone()] });
        assert!(like_glass(&glass2) && !like_glass(&d("phone", "Smartphone", false)));
        assert_eq!(other_device(&list, Some("glass"), None, None, &phone), None, "not Glass on the iPad");
        let list = json!({ "devices": [d("glass", "Smartphone", false), glass2, d("phone", "Smartphone", false)] });
        assert_eq!(other_device(&list, Some("glass"), None, None, &phone).unwrap().0, "phone", "the Spotify app, with Glass on the iPad left out of the count");
        // One that says it can't play.
        let mut off = d("phone", "Smartphone", false);
        off["can_play"] = json!(false);
        assert_eq!(other_device(&json!({ "devices": [off] }), None, None, None, &phone), None);
    }

    #[test]
    fn deadlines() {
        assert!(!Deadline::within(RESUME_WITHIN).passed());
        assert!(Deadline(SystemTime::now() - Duration::from_secs(1)).passed());
    }

    #[test]
    fn carrying_on_names_the_song_and_its_place() {
        assert_eq!(resume_body("spotify:playlist:p", &[], "spotify:track:t", 61_000), Some(json!({ "context_uri": "spotify:playlist:p", "offset": { "uri": "spotify:track:t" }, "position_ms": 61_000 })));
        assert_eq!(resume_body("", &[], "spotify:track:t", 5), Some(json!({ "uris": ["spotify:track:t"], "position_ms": 5 })));
        assert_eq!(resume_body("spotify:playlist:p", &[], "", 5), None, "nothing was on");
    }

    #[test]
    fn a_list_of_songs_carries_on_as_that_list() {
        let list = songs(&json!({ "uris": ["spotify:track:a", "spotify:track:b", "spotify:track:c"] }));
        let among = json!({ "uris": ["spotify:track:a", "spotify:track:b", "spotify:track:c"], "offset": { "position": 1 }, "position_ms": 7 });
        // (Spotify's name for a list; asking for it gets 400.)
        assert_eq!(resume_body("spotify:web-api", &list, "spotify:track:b", 7), Some(among.clone()));
        assert_eq!(resume_body("", &list, "spotify:track:b", 7), Some(among.clone()));
        let alone = json!({ "uris": ["spotify:track:z"], "position_ms": 7 });
        assert_eq!(resume_body("spotify:web-api", &list, "spotify:track:z", 7), Some(alone), "similar songs came after the list");
        let playlist = resume_body("spotify:playlist:p", &list, "spotify:track:b", 7).unwrap();
        assert_eq!(playlist["context_uri"], "spotify:playlist:p");

        // The second time in a row that it doesn't play: the song alone.
        let mut failures = Failures::default();
        failures.again();
        assert_eq!(simpler(playlist.clone(), &failures), playlist);
        failures.again();
        let only_b = json!({ "uris": ["spotify:track:b"], "position_ms": 7 });
        assert_eq!(simpler(playlist, &failures), only_b);
        assert_eq!(simpler(among, &failures), only_b);
    }
}
