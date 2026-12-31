//! What the people the listener follows are playing: Spotify's Listening activity.
//!
//! The panel of the current Spotify clients reads `POST /listening-activity/v1/feed`,
//! which also says who is listening right now. The older desktop client read
//! `GET /presence-view/v1/buddylist`, which only lists the last finished song of each
//! friend but already carries their names and pictures. There is no official Web API
//! for either. Both are read with the signed-in session's own token.

use crate::catalog::{image_url, load_track, parse_profile_view, ImageSet, ImageSource};
use crate::client::ApiClient;
use crate::error::SpotifyError;
use crate::pathfinder::Pathfinder;
use crate::spclient::SpClient;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const FEED: &str = "https://spclient.wg.spotify.com/listening-activity/v1/feed";
const BUDDYLIST: &str = "https://spclient.wg.spotify.com/presence-view/v1/buddylist";
/// How many entries the live feed is asked for.
const FEED_LIMIT: u32 = 100;
/// How many name and song reads run at once on a first load.
const READS: usize = 6;
/// Most names and songs kept between polls.
const KEPT: usize = 512;
/// A name or song that could not be read is not asked for again right away.
const MISS_TTL: Duration = Duration::from_secs(600);

/// One friend, with the song they are playing or last played.
#[derive(Clone, Debug, Default)]
pub struct FriendActivity {
    pub user_uri: String,
    pub user_name: String,
    pub avatar: ImageSet,
    /// Milliseconds since the epoch.
    pub timestamp_ms: i64,
    /// Whether the friend is playing the song right now. Only the live feed says so.
    pub playing: bool,
    pub track_uri: String,
    pub track_name: String,
    pub artist_name: String,
    /// The first artist, for opening their page. Empty when unknown.
    pub artist_uri: String,
    pub cover: ImageSet,
}

/// Why the list could not be read. The panel tells these apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FriendsError {
    /// Spotify refused the session (401/403): this account cannot read the list.
    Unavailable,
    /// No answer, a timeout, or a server error. Trying again later may work.
    Network,
    /// An answer that is not the list.
    BadResponse,
}

impl FriendsError {
    fn of(err: &SpotifyError) -> Self {
        match err {
            SpotifyError::Status { status: 401 | 403, .. } => Self::Unavailable,
            SpotifyError::Status { status, .. } if *status >= 500 || *status == 429 => Self::Network,
            SpotifyError::Http(_) | SpotifyError::MissingToken => Self::Network,
            _ => Self::BadResponse,
        }
    }
    /// Of two failures, the one that says more: a refusal beats the rest.
    fn worse(a: Self, b: Self) -> Self {
        if a == Self::Unavailable || b == Self::Unavailable {
            Self::Unavailable
        } else if a == Self::Network || b == Self::Network {
            Self::Network
        } else {
            Self::BadResponse
        }
    }
}

/// Names and pictures that rarely change, kept between polls so each refresh
/// asks only for the list itself. Only answers are kept, and items that could
/// not be read wait for a while before they are asked for again.
#[derive(Default)]
pub struct FriendsCache {
    profiles: Mutex<HashMap<String, (String, ImageSet)>>,
    tracks: Mutex<HashMap<String, TrackInfo>>,
    missed_profiles: Mutex<HashMap<String, Instant>>,
    missed_tracks: Mutex<HashMap<String, Instant>>,
}

/// What the panel shows of a song: title, artist names, first artist, cover.
type TrackInfo = (String, String, String, ImageSet);

fn keep<K: Eq + std::hash::Hash, V>(map: &mut HashMap<K, V>, key: K, value: V) {
    if map.len() >= KEPT {
        map.clear();
    }
    map.insert(key, value);
}

fn recently_missed(missed: &HashMap<String, Instant>, key: &str) -> bool {
    missed.get(key).is_some_and(|at| at.elapsed() < MISS_TTL)
}

fn text(v: &Value, key: &str) -> Option<String> {
    v.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn image(url: Option<String>) -> ImageSet {
    match url {
        Some(url) => ImageSet {
            sources: vec![ImageSource {
                url: image_url(&url),
                width: None,
                height: None,
            }],
        },
        None => ImageSet::default(),
    }
}

fn user_id(uri: &str) -> &str {
    uri.rsplit(':').next().unwrap_or(uri)
}

/// Milliseconds since the epoch of an ISO 8601 time such as `2026-10-14T17:30:00.123Z`
/// or `2026-10-14T19:30:00+02:00`.
pub fn parse_iso_ms(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() < 19 || b[4] != b'-' || b[7] != b'-' || (b[10] != b'T' && b[10] != b' ') || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let num = |from: usize, len: usize| {
        let digits = &b[from..from + len];
        if !digits.iter().all(u8::is_ascii_digit) { return None }
        std::str::from_utf8(digits).ok()?.parse::<i64>().ok()
    };
    let (y, m, d) = (num(0, 4)?, num(5, 2)?, num(8, 2)?);
    let (hh, mm, ss) = (num(11, 2)?, num(14, 2)?, num(17, 2)?);
    let last = match m {
        2 if y % 4 == 0 && (y % 100 != 0 || y % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => return None,
    };
    if !(1..=last).contains(&d) || hh > 23 || mm > 59 || ss > 60 {
        return None;
    }
    let mut rest = &s[19..];
    let mut millis = 0;
    if let Some(frac) = rest.strip_prefix('.') {
        let digits: String = frac.chars().take_while(char::is_ascii_digit).collect();
        if digits.is_empty() {
            return None;
        }
        let mut ms = digits.chars().take(3).collect::<String>();
        while ms.len() < 3 {
            ms.push('0');
        }
        millis = ms.parse::<i64>().ok()?;
        rest = &frac[digits.len()..];
    }
    let offset = match rest.as_bytes().first() {
        None => 0,
        Some(b'Z' | b'z') if rest.len() == 1 => 0,
        Some(sign @ (b'+' | b'-')) => {
            let t = &rest[1..];
            let (h, m) = match t.len() {
                5 if t.as_bytes()[2] == b':' => (t[..2].parse::<i64>().ok()?, t[3..].parse::<i64>().ok()?),
                4 => (t.get(..2)?.parse::<i64>().ok()?, t.get(2..)?.parse::<i64>().ok()?),
                2 => (t.parse::<i64>().ok()?, 0),
                _ => return None,
            };
            if !(0..24).contains(&h) || !(0..60).contains(&m) { return None }
            let secs = h * 3600 + m * 60;
            if *sign == b'+' { secs } else { -secs }
        }
        _ => return None,
    };
    let secs = days_from_civil(y, m, d) * 86_400 + hh * 3_600 + mm * 60 + ss - offset;
    Some(secs * 1000 + millis)
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = y - i64::from(m <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// One entry of the live feed, before names are known.
#[derive(Clone, Debug, PartialEq)]
struct LiveEntry {
    user_uri: String,
    track_uri: String,
    playing: bool,
    timestamp_ms: i64,
}

/// Keeps each friend's latest entry, friends listening now first, then newest first.
fn latest_per_friend<T>(items: Vec<T>, user: impl Fn(&T) -> &str, time: impl Fn(&T) -> i64, playing: impl Fn(&T) -> bool) -> Vec<T> {
    let mut latest: HashMap<String, T> = HashMap::new();
    for item in items {
        let key = user(&item).to_string();
        match latest.get(&key) {
            Some(known) if time(known) >= time(&item) => {}
            _ => {
                latest.insert(key, item);
            }
        }
    }
    let mut out: Vec<T> = latest.into_values().collect();
    out.sort_by(|a, b| playing(b).cmp(&playing(a)).then(time(b).cmp(&time(a))).then(user(a).cmp(user(b))));
    out
}

/// Reads the live feed. An answer without its list fails rather than pass for nobody listening.
fn parse_feed(json: &Value) -> Result<Vec<LiveEntry>, FriendsError> {
    let entities = json
        .get("entities")
        .and_then(Value::as_array)
        .ok_or(FriendsError::BadResponse)?;
    let mut entries = Vec::new();
    for item in entities {
        let Some(entity) = item.get("userEntity").or_else(|| item.get("followEntity")) else {
            continue;
        };
        let Some(user_uri) = text(entity, "uri").filter(|u| u.starts_with("spotify:user:")) else {
            continue;
        };
        let Some(activity) = entity.get("activity") else {
            continue;
        };
        let Some(track_uri) = text(activity, "entityUri").filter(|u| u.starts_with("spotify:track:")) else {
            continue;
        };
        let Some(timestamp_ms) = activity.get("timestamp").and_then(|t| match t {
            Value::String(s) => parse_iso_ms(s).or_else(|| s.parse::<i64>().ok()),
            Value::Number(n) => n.as_i64(),
            _ => None,
        }) else {
            continue;
        };
        entries.push(LiveEntry {
            user_uri,
            track_uri,
            playing: activity.get("isPlaying").and_then(Value::as_bool).unwrap_or(false),
            timestamp_ms,
        });
    }
    Ok(latest_per_friend(entries, |e| &e.user_uri, |e| e.timestamp_ms, |e| e.playing))
}

/// Reads the older buddy list, which already names friends, songs, artists and covers.
fn parse_buddylist(json: &Value) -> Result<Vec<FriendActivity>, FriendsError> {
    let friends = json
        .get("friends")
        .and_then(Value::as_array)
        .ok_or(FriendsError::BadResponse)?;
    let out = friends
        .iter()
        .filter_map(|friend| {
            let user = friend.get("user")?;
            let track = friend.get("track")?;
            let user_uri = text(user, "uri")?;
            Some(FriendActivity {
                user_name: text(user, "name").unwrap_or_else(|| user_id(&user_uri).to_string()),
                avatar: image(text(user, "imageUrl")),
                timestamp_ms: friend.get("timestamp")?.as_i64()?,
                playing: false,
                track_uri: text(track, "uri")?,
                track_name: text(track, "name").unwrap_or_default(),
                artist_name: track.get("artist").and_then(|a| text(a, "name")).unwrap_or_default(),
                artist_uri: track.get("artist").and_then(|a| text(a, "uri")).unwrap_or_default(),
                cover: image(text(track, "imageUrl")),
                user_uri,
            })
        })
        .collect();
    Ok(latest_per_friend(out, |f| &f.user_uri, |f| f.timestamp_ms, |f| f.playing))
}

async fn feed(sp: &SpClient) -> Result<Vec<u8>, SpotifyError> {
    let body = serde_json::json!({ "unused": true, "resultLimit": FEED_LIMIT }).to_string();
    let client_token = sp.client_token_cached().await.ok();
    let mut headers = vec![("Accept", "application/json"), ("Content-Type", "application/json")];
    if let Some(token) = client_token.as_deref() {
        headers.push(("client-token", token));
    }
    // No query parameters: the feed answers 404 when metrics and salt are added.
    sp.api()
        .post_bytes_with_headers(FEED, body.into_bytes(), &headers)
        .await
}

/// Reads what friends are listening to, newest first, with the live feed and,
/// when that does not answer, the older buddy list.
pub async fn load(api: &ApiClient, cache: &FriendsCache) -> Result<Vec<FriendActivity>, FriendsError> {
    let sp = SpClient::new(api.clone());
    let live = match feed(&sp).await {
        Ok(bytes) => serde_json::from_slice::<Value>(&bytes)
            .map_err(|_| FriendsError::BadResponse)
            .and_then(|json| parse_feed(&json)),
        Err(err) => Err(FriendsError::of(&err)),
    };
    match live {
        Ok(entries) => Ok(enrich(api, &sp, cache, entries).await),
        Err(feed_error) => {
            let buddy = match api.get_bytes(BUDDYLIST, "application/json").await {
                Ok(bytes) => serde_json::from_slice::<Value>(&bytes)
                    .map_err(|_| FriendsError::BadResponse)
                    .and_then(|json| parse_buddylist(&json)),
                Err(err) => Err(FriendsError::of(&err)),
            };
            buddy.map_err(|buddy_error| FriendsError::worse(feed_error, buddy_error))
        }
    }
}

async fn enrich(api: &ApiClient, sp: &SpClient, cache: &FriendsCache, entries: Vec<LiveEntry>) -> Vec<FriendActivity> {
    let users: HashSet<String> = {
        let missing: HashSet<String> = {
            let profiles = cache.profiles.lock().unwrap_or_else(|e| e.into_inner());
            entries
                .iter()
                .map(|e| user_id(&e.user_uri).to_string())
                .filter(|id| !profiles.contains_key(id))
                .collect()
        };
        let missed = cache.missed_profiles.lock().unwrap_or_else(|e| e.into_inner());
        missing.into_iter().filter(|id| !recently_missed(&missed, id)).collect()
    };
    let tracks: HashSet<String> = {
        let missing: HashSet<String> = {
            let known = cache.tracks.lock().unwrap_or_else(|e| e.into_inner());
            entries
                .iter()
                .map(|e| e.track_uri.clone())
                .filter(|uri| !known.contains_key(uri))
                .collect()
        };
        let missed = cache.missed_tracks.lock().unwrap_or_else(|e| e.into_inner());
        missing.into_iter().filter(|uri| !recently_missed(&missed, uri)).collect()
    };
    let limit = Arc::new(tokio::sync::Semaphore::new(READS));
    let mut reads = tokio::task::JoinSet::new();
    for id in users {
        let (sp, limit) = (sp.clone(), limit.clone());
        let key = id.clone();
        reads.spawn(async move {
            let _turn = limit.acquire_owned().await;
            let profile = sp
                .profile_view_proto(&id, 0, 0, 0)
                .await
                .ok()
                .and_then(|bytes| parse_profile_view(&bytes).ok())
                .map(|p| {
                    let name = if p.display_name.is_empty() { id.clone() } else { p.display_name };
                    (name, p.image)
                });
            Read::Profile(key, profile)
        });
    }
    let pf = Pathfinder::new(api.clone());
    for uri in tracks {
        let (pf, limit) = (pf.clone(), limit.clone());
        let key = uri.clone();
        reads.spawn(async move {
            let _turn = limit.acquire_owned().await;
            let track = load_track(&pf, &uri)
                .await
                .ok()
                .filter(|t| !t.title.is_empty() && t.title != "Unknown track")
                .map(|t| {
                    let artist = t
                        .artists
                        .iter()
                        .map(|a| a.uri.clone())
                        .find(|u| u.starts_with("spotify:artist:"))
                        .unwrap_or_default();
                    (t.title, t.artist_names, artist, t.art)
                });
            Read::Track(key, track)
        });
    }
    let now = Instant::now();
    while let Some(done) = reads.join_next().await {
        match done {
            Ok(Read::Profile(id, Some((name, image)))) => {
                let mut missed = cache.missed_profiles.lock().unwrap_or_else(|e| e.into_inner());
                missed.remove(&id);
                drop(missed);
                keep(&mut cache.profiles.lock().unwrap_or_else(|e| e.into_inner()), id, (name, image));
            }
            Ok(Read::Profile(id, None)) => {
                let mut missed = cache.missed_profiles.lock().unwrap_or_else(|e| e.into_inner());
                keep(&mut missed, id, now);
            }
            Ok(Read::Track(uri, Some((title, artists, artist, art)))) => {
                let mut missed = cache.missed_tracks.lock().unwrap_or_else(|e| e.into_inner());
                missed.remove(&uri);
                drop(missed);
                keep(&mut cache.tracks.lock().unwrap_or_else(|e| e.into_inner()), uri, (title, artists, artist, art));
            }
            Ok(Read::Track(uri, None)) => {
                let mut missed = cache.missed_tracks.lock().unwrap_or_else(|e| e.into_inner());
                keep(&mut missed, uri, now);
            }
            _ => {}
        }
    }
    let profiles = cache.profiles.lock().unwrap_or_else(|e| e.into_inner());
    let known = cache.tracks.lock().unwrap_or_else(|e| e.into_inner());
    entries
        .into_iter()
        .map(|e| {
            let profile = profiles.get(user_id(&e.user_uri));
            let track = known.get(&e.track_uri);
            FriendActivity {
                user_name: profile
                    .map(|p| p.0.clone())
                    .unwrap_or_else(|| user_id(&e.user_uri).to_string()),
                avatar: profile.map(|p| p.1.clone()).unwrap_or_default(),
                track_name: track.map(|t| t.0.clone()).unwrap_or_default(),
                artist_name: track.map(|t| t.1.clone()).unwrap_or_default(),
                artist_uri: track.map(|t| t.2.clone()).unwrap_or_default(),
                cover: track.map(|t| t.3.clone()).unwrap_or_default(),
                user_uri: e.user_uri,
                timestamp_ms: e.timestamp_ms,
                playing: e.playing,
                track_uri: e.track_uri,
            }
        })
        .collect()
}

enum Read {
    Profile(String, Option<(String, ImageSet)>),
    Track(String, Option<(String, String, String, ImageSet)>),
}

/// How long ago something happened, in the short form of Spotify's panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ago {
    Now,
    Minutes(i64),
    Hours(i64),
    Days(i64),
    Weeks(i64),
}

pub fn ago(timestamp_ms: i64, now_ms: i64) -> Ago {
    let secs = (now_ms.saturating_sub(timestamp_ms) / 1000).max(0);
    if secs < 60 {
        Ago::Now
    } else if secs < 3_600 {
        Ago::Minutes(secs / 60)
    } else if secs < 86_400 {
        Ago::Hours(secs / 3_600)
    } else if secs < 7 * 86_400 {
        Ago::Days(secs / 86_400)
    } else {
        Ago::Weeks(secs / (7 * 86_400))
    }
}

/// `1m`, `3h`, `2d`, `1w`, as next to the names in the screenshot.
pub fn short_ago(ago: Ago) -> String {
    match ago {
        Ago::Now => "now".into(),
        Ago::Minutes(n) => format!("{n}m"),
        Ago::Hours(n) => format!("{n}h"),
        Ago::Days(n) => format!("{n}d"),
        Ago::Weeks(n) => format!("{n}w"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn feed_fixture() -> Value {
        json!({"entities": [
            {"followEntity": {"uri": "spotify:user:a", "activity": {
                "entityUri": "spotify:track:1", "isPlaying": false,
                "contextUri": "spotify:playlist:p", "timestamp": "2026-10-14T17:00:00Z"}}},
            {"userEntity": {"uri": "spotify:user:b", "activity": {
                "entityUri": "spotify:track:2", "isPlaying": true,
                "timestamp": "2026-10-14T16:30:00Z"}}},
            {"followEntity": {"uri": "spotify:user:a", "activity": {
                "entityUri": "spotify:track:3", "timestamp": "2026-10-14T17:10:00.500Z"}}},
            {"followEntity": {"uri": "spotify:user:c", "activity": {
                "entityUri": "spotify:episode:4", "timestamp": "2026-10-14T17:20:00Z"}}},
            {"followEntity": {"uri": "spotify:user:d", "activity": {
                "entityUri": "spotify:track:5", "isPlaying": true,
                "timestamp": "2026-10-14T15:00:00Z"}}},
            {"artistEntity": {"uri": "spotify:artist:d"}},
        ]})
    }

    #[test]
    fn the_live_feed_keeps_each_friends_latest_song_with_listeners_first() {
        let live = parse_feed(&feed_fixture()).unwrap();
        let users: Vec<&str> = live.iter().map(|e| e.user_uri.as_str()).collect();
        // b and d are listening now (d earlier than b); a finished later than both.
        assert_eq!(users, ["spotify:user:b", "spotify:user:d", "spotify:user:a"]);
        assert_eq!(live[2].track_uri, "spotify:track:3");
        assert!(live[0].playing && live[1].playing && !live[2].playing);
        assert_eq!(live[2].timestamp_ms, parse_iso_ms("2026-10-14T17:10:00Z").unwrap() + 500);
    }

    #[test]
    fn an_answer_without_a_list_is_not_an_empty_list() {
        assert_eq!(parse_feed(&json!({})), Err(FriendsError::BadResponse));
        assert!(matches!(parse_buddylist(&json!({"error": "x"})), Err(FriendsError::BadResponse)));
        assert_eq!(parse_feed(&json!({"entities": []})), Ok(vec![]));
        assert!(parse_buddylist(&json!({"friends": []})).unwrap().is_empty());
    }

    #[test]
    fn the_buddy_list_reads_names_and_pictures_newest_first() {
        let json = json!({"friends": [
            {"timestamp": 1000, "user": {"uri": "spotify:user:a", "name": "Ann", "imageUrl": "spotify:image:abc"},
             "track": {"uri": "spotify:track:1", "name": "Old", "imageUrl": "http://i.scdn.co/image/x",
                       "artist": {"uri": "spotify:artist:1", "name": "Band"}}},
            {"timestamp": 2000, "user": {"uri": "spotify:user:b", "name": ""},
             "track": {"uri": "spotify:track:2", "name": "New"}},
            {"timestamp": 3000, "user": {"uri": "spotify:user:a", "name": "Ann"},
             "track": {"uri": "spotify:track:9", "name": "Newer"}},
            {"timestamp": 4000, "user": {"uri": "spotify:user:c", "name": "Cy"}},
        ]});
        let friends = parse_buddylist(&json).unwrap();
        assert_eq!(friends.len(), 2);
        assert_eq!(friends[0].user_name, "Ann");
        assert_eq!(friends[0].track_name, "Newer");
        assert_eq!(friends[1].user_name, "b");
        assert_eq!(friends[1].track_name, "New");
        assert!(friends.iter().all(|f| !f.playing));
        let ann = parse_buddylist(&json!({"friends": [json["friends"][0].clone()]})).unwrap();
        assert_eq!(ann[0].avatar.sources[0].url, "https://i.scdn.co/image/abc");
        assert_eq!(ann[0].artist_name, "Band");
        assert_eq!(ann[0].artist_uri, "spotify:artist:1");
        assert!(friends[1].artist_uri.is_empty());
        assert_eq!(ann[0].cover.sources[0].url, "http://i.scdn.co/image/x");
    }

    #[test]
    fn iso_times_are_read_with_fractions_and_offsets() {
        let base = parse_iso_ms("2026-10-14T17:00:00Z").unwrap();
        assert_eq!(base, 1_791_997_200_000);
        assert_eq!(parse_iso_ms("2026-10-14T17:00:00.25Z"), Some(base + 250));
        assert_eq!(parse_iso_ms("2026-10-14T19:00:00+02:00"), Some(base));
        assert_eq!(parse_iso_ms("2026-10-14T12:00:00-0500"), Some(base));
        assert_eq!(parse_iso_ms("yesterday"), None);
        assert_eq!(parse_iso_ms("2026-13-14T17:00:00Z"), None);
    }

    #[test]
    fn a_malformed_offset_is_no_time_instead_of_a_panic() {
        // Four bytes, but the second one is a letter of two bytes, so byte 2 is inside it.
        assert_eq!(parse_iso_ms("2026-10-14T17:10:00+1é2"), None);
        assert_eq!(parse_iso_ms("2026-10-14T17:10:00-1é2"), None);
        assert_eq!(parse_iso_ms("2026-10-14T17:10:00+é12"), None);
        assert_eq!(parse_iso_ms("2026-10-14T17:10:00+12é"), None);
    }

    #[test]
    fn relative_times_are_short() {
        let now = 10_000_000_000;
        let s = |secs: i64| short_ago(ago(now - secs * 1000, now));
        assert_eq!(s(5), "now");
        assert_eq!(s(59), "now");
        assert_eq!(s(60), "1m");
        assert_eq!(s(3_599), "59m");
        assert_eq!(s(3_600), "1h");
        assert_eq!(s(2 * 3_600 + 5), "2h");
        assert_eq!(s(86_400), "1d");
        assert_eq!(s(2 * 86_400), "2d");
        assert_eq!(s(8 * 86_400), "1w");
        // A clock that is behind Spotify's does not show a negative time.
        assert_eq!(short_ago(ago(now + 5_000, now)), "now");
    }

    #[test]
    fn failures_are_told_apart() {
        let status = |status| SpotifyError::Status { status, body: String::new() };
        assert_eq!(FriendsError::of(&status(401)), FriendsError::Unavailable);
        assert_eq!(FriendsError::of(&status(403)), FriendsError::Unavailable);
        assert_eq!(FriendsError::of(&status(503)), FriendsError::Network);
        assert_eq!(FriendsError::of(&status(429)), FriendsError::Network);
        assert_eq!(FriendsError::of(&status(404)), FriendsError::BadResponse);
        assert_eq!(FriendsError::of(&SpotifyError::MissingToken), FriendsError::Network);
        assert_eq!(FriendsError::worse(FriendsError::BadResponse, FriendsError::Unavailable), FriendsError::Unavailable);
        assert_eq!(FriendsError::worse(FriendsError::BadResponse, FriendsError::Network), FriendsError::Network);
    }
}
