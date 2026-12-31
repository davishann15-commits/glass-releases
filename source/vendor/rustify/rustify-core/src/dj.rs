//! Spotify DJ: Lexicon pages for radio, playlist signals for typed requests.
use crate::{
    catalog::{load_tracks, ImageSource, Track},
    proto::*,
    ApiClient, SpClient, SpotifyError,
};
use base64::{prelude::BASE64_STANDARD as B64, Engine};
use rustify_proto::endpoints::SPCLIENT_BASE;
use serde_json::{json, Value};
use std::{
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::Duration,
};

pub const URI: &str = "spotify:playlist:37i9dQZF1EYkqdzj48dyYq";
/// The DJ's playlist id, also when Spotify wraps it in a legacy user URI.
const ID: &str = "37i9dQZF1EYkqdzj48dyYq";
pub const UNAVAILABLE: &str = "DJ is unavailable for this account or region.";
/// Whether `uri` names Spotify's DJ, in any of the link forms Spotify sends.
pub fn is_uri(uri: &str) -> bool {
    uri == URI || uri.contains(ID)
}
const SESSION: &str = "lexicon-session-provider/context-resolve/v2/session";
const NEXT: &str = "list-next-page";
type Result<T> = std::result::Result<T, &'static str>;

#[derive(Clone)]
pub struct Clip {
    audio: Arc<Vec<u8>>,
    pub text: Arc<str>,
}
impl std::fmt::Debug for Clip {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DJ audio")
    }
}
impl Clip {
    pub fn from_mp3(bytes: Vec<u8>, text: String) -> Self {
        Self {
            audio: Arc::new(bytes),
            text: text.into(),
        }
    }

    pub fn decode(&self) -> std::result::Result<rustify_audio::DecodedAudio, String> {
        rustify_audio::decode_file_bytes((*self.audio).clone(), "mp3")
    }
}

pub struct Page {
    pub tracks: Vec<Track>,
    pub next: Option<Cursor>,
    pub missed_voice: bool,
}

#[derive(Clone)]
pub struct Cursor(Source);
#[derive(Clone)]
enum Source {
    Radio(String),
    Request {
        revision: Value,
        action: Value,
        ids: Vec<String>,
        market: String,
    },
}

#[derive(Default)]
struct Line {
    ssml: String,
    provider: String,
    voice: String,
    image: String,
}

fn nested(buf: &[u8], tag: u32) -> Option<&[u8]> {
    first_bytes(&parse_fields(buf).ok()?, tag)
}

impl Line {
    fn metadata(v: &Value, slot: &str) -> Option<Self> {
        let value = |k: &str| {
            v[format!("narration.{slot}.{k}")]
                .as_str()
                .unwrap_or("")
                .to_owned()
        };
        let ssml = value("ssml");
        (!ssml.is_empty()).then(|| Self {
            ssml,
            provider: value("tts_provider"),
            voice: value("voice"),
            image: value("image"),
        })
    }

    fn auxiliary(attrs: &Value, slot: u32) -> Option<Self> {
        let encoded = attrs["formatAttributes"]
            .as_array()?
            .iter()
            .find(|kv| kv["key"] == "auxiliary_media")?["value"]
            .as_str()?;
        if encoded.len() > 200_000 {
            return None;
        }
        let data = B64.decode(encoded).ok()?;
        let item = nested(nested(&data, slot)?, 1)?;
        let tts = nested(nested(item, 2)?, 1)?;
        let value = |n| String::from_utf8_lossy(nested(tts, n).unwrap_or_default()).into_owned();
        let ssml = value(2);
        (!ssml.is_empty()).then(|| Self {
            ssml,
            voice: value(3),
            provider: value(4),
            ..Default::default()
        })
    }

    fn request(&self) -> Vec<u8> {
        let mut b = Vec::new();
        field_string(&mut b, 2, &self.ssml);
        field_varint(&mut b, 3, 5); // MP3
        let voice = self.voice.trim_start_matches("VOICE").parse().unwrap_or(1);
        field_varint(&mut b, 5, voice);
        let provider = match self.provider.as_str() {
            "CLOUD_TTS" => 1,
            "READSPEAKER" => 2,
            "POLLY" => 3,
            "WELL_SAID" => 4,
            "SONANTIC_DEPRECATED" => 5,
            "OPENAI" => 7,
            "SONANTIC_LARGE" => 8,
            "ELEVEN_LABS" => 9,
            _ => 6,
        };
        field_varint(&mut b, 6, provider);
        field_varint(&mut b, 7, 44100);
        b
    }

    async fn track(self, api: &ApiClient) -> Option<Track> {
        static ID: AtomicU64 = AtomicU64::new(1);
        // reqwest follows Spotify's 303 to the audio CDN, stripping Authorization.
        let bytes = api
            .post_bytes_with_headers(
                &format!("{SPCLIENT_BASE}/client-tts/v1/fulfill"),
                self.request(),
                &[("Content-Type", "application/x-protobuf")],
            )
            .await
            .ok()?;
        if bytes.is_empty() || bytes.len() > 8_000_000 {
            return None;
        }
        let mut track = Track {
            uri: format!("rustify:dj:{}", ID.fetch_add(1, Ordering::Relaxed)),
            title: "DJ is speaking".into(),
            artist_names: "Spotify DJ".into(),
            color: Some(0x1352f7),
            playable: true,
            narration: Some(Clip::from_mp3(
                bytes,
                crate::catalog::strip_html(&self.ssml),
            )),
            ..Default::default()
        };
        if self.image.starts_with("https://i.scdn.co/") {
            track.art.sources.push(ImageSource {
                url: self.image,
                ..Default::default()
            });
        }
        Some(track)
    }
}

fn failed(e: SpotifyError) -> &'static str {
    match e {
        SpotifyError::Status {
            status: 403 | 404, ..
        } => UNAVAILABLE,
        SpotifyError::Status { status: 429, .. } => "Spotify is busy. Try again in a minute.",
        _ => "Couldn’t reach Spotify DJ. Try again.",
    }
}

fn page_url(v: &Value) -> Option<String> {
    let path = v["next_page_url"].as_str()?.strip_prefix("hm://")?;
    let tail = path.strip_prefix(SESSION)?.strip_prefix('/')?;
    if tail.is_empty() || tail.split('?').next()?.contains("..") {
        return None;
    }
    Some(format!("{SPCLIENT_BASE}/{path}"))
}

async fn assemble(
    api: &ApiClient,
    uris: Vec<String>,
    lines: Vec<(usize, Line)>,
    next: Option<Cursor>,
) -> Result<Page> {
    if uris.is_empty() {
        return Err("DJ returned no songs. Try another request.");
    }
    let mut tasks = tokio::task::JoinSet::new();
    let count = lines.len();
    for (pos, line) in lines.into_iter().take(12) {
        let api = api.clone();
        tasks.spawn(async move {
            (
                pos,
                tokio::time::timeout(Duration::from_secs(10), line.track(&api))
                    .await
                    .ok()
                    .flatten(),
            )
        });
    }
    let songs = load_tracks(api, &uris).await;
    if !songs.iter().any(|t| t.playable) {
        return Err("DJ couldn’t load these tracks. Try again.");
    }
    let mut ordered = Vec::new();
    while let Some(res) = tasks.join_next().await {
        if let Ok((pos, Some(t))) = res {
            ordered.push((pos, t))
        }
    }
    let missed_voice = ordered.len() != count;
    let mut tracks: Vec<_> = songs
        .into_iter()
        .enumerate()
        .filter(|(_, t)| t.playable)
        .map(|(i, t)| (i * 3 + 2, t))
        .collect();
    tracks.extend(ordered);
    tracks.sort_by_key(|(i, _)| *i);
    Ok(Page {
        tracks: tracks.into_iter().map(|(_, t)| t).collect(),
        next,
        missed_voice,
    })
}

async fn radio(api: &ApiClient, url: String, welcome: Option<Line>) -> Result<Page> {
    let page = api.get_json(&url).await.map_err(failed)?;
    let mut lines: Vec<_> = welcome.into_iter().map(|l| (0, l)).collect();
    let mut uris = Vec::new();
    for item in page["tracks"].as_array().into_iter().flatten().take(30) {
        if let Some(uri) = song(item) {
            let i = uris.len() * 3;
            uris.push(uri);
            for (slot, pos) in [("intro", i + 1), ("outro", i + 3)] {
                if let Some(line) = Line::metadata(&item["metadata"], slot) {
                    lines.push((pos, line))
                }
            }
        }
    }
    let next = page_url(&page)
        .filter(|u| *u != url)
        .map(|u| Cursor(Source::Radio(u)));
    assemble(api, uris, lines, next).await
}

fn song(v: &Value) -> Option<String> {
    let uri = v["uri"].as_str()?;
    let id = uri.strip_prefix("spotify:track:")?;
    (id.len() == 22 && id.bytes().all(|b| b.is_ascii_alphanumeric())).then(|| uri.to_owned())
}

/// Whether the DJ playlist metadata is reachable for this account. `None`
/// means the check itself failed (offline, rate limit), so the caller should
/// keep its previous known state; `Some(false)` is a definite server refusal.
pub async fn available(api: &ApiClient) -> Option<bool> {
    match list(api, "", None).await {
        Ok(v) => Some(items(&v).next().is_some()),
        Err(UNAVAILABLE) => Some(false),
        Err(_) => None,
    }
}

pub async fn start(api: &ApiClient) -> Result<Page> {
    let session = api
        .get_json(&format!(
            "{SPCLIENT_BASE}/{SESSION}?contextUri={URI}&reason=interactive"
        ))
        .await
        .map_err(failed)?;
    let first = page_url(&session["pages"][0]).ok_or("Spotify did not return a DJ session.")?;
    radio(api, first, Line::metadata(&session["metadata"], "welcome")).await
}

fn action(v: &Value, name: &str) -> Option<Value> {
    v["availableSignals"]
        .as_array()?
        .iter()
        .find(|a| a["identifier"] == name)
        .cloned()
}

fn payload(text: &str) -> Result<String> {
    let text = text.trim();
    if text.is_empty() || text.chars().count() > 500 || text.chars().any(char::is_control) {
        return Err("Enter a request of 1–500 characters.");
    }
    let mut b = Vec::new();
    field_string(&mut b, 1, text);
    field_varint(&mut b, 2, 2);
    // Signal.client_payload is a bytes field containing a base64 string.
    Ok(B64.encode(B64.encode(b)))
}

async fn list(api: &ApiClient, market: &str, signal: Option<(&Value, Value)>) -> Result<Value> {
    let token = SpClient::new(api.clone())
        .client_token_cached()
        .await
        .map_err(failed)?;
    let path = if signal.is_some() { "/signals" } else { "" };
    let mut url = format!(
        "{SPCLIENT_BASE}/playlist/v2/playlist/{}{path}?format=json&product=0",
        &URI["spotify:playlist:".len()..]
    );
    if market.len() == 2 && market.bytes().all(|b| b.is_ascii_alphabetic()) {
        url.push_str(&format!("&country={market}"))
    }
    let headers = [
        ("client-token", token.as_str()),
        ("spotify-list-player-enabled", "true"),
        (
            "x-accept-list-items",
            "audio-track, audio-episode, video-episode, audiobook",
        ),
        ("Accept", "application/json"),
        ("Content-Type", "application/json"),
    ];
    let bytes = if let Some((revision, action)) = signal {
        let b = json!({"baseRevision":revision,"emittedSignals":[action]});
        api.post_bytes_with_headers(&url, b.to_string().into_bytes(), &headers)
            .await
    } else {
        api.get_with_headers(&url, &headers).await
    }
    .map_err(failed)?;
    serde_json::from_slice(&bytes).map_err(|_| "Unexpected DJ response.")
}

fn items(v: &Value) -> impl Iterator<Item = &Value> {
    v["contents"]["items"].as_array().into_iter().flatten()
}
fn prompt(v: &Value) -> Option<Value> {
    items(v).find_map(|i| action(&i["attributes"], "prompt"))
}
async fn more(api: &ApiClient, market: &str, v: &Value) -> Result<Value> {
    let a = action(&v["contents"], NEXT).ok_or("DJ did not offer another set.")?;
    list(api, market, Some((&v["revision"], a))).await
}
pub async fn request(api: &ApiClient, market: &str, text: &str) -> Result<Page> {
    let input = payload(text)?;
    let mut v = list(api, market, None).await?;
    if prompt(&v).is_none() {
        v = more(api, market, &v).await?
    }
    let mut a = prompt(&v).ok_or("Spotify hasn’t enabled DJ requests for this account.")?;
    a["clientPayload"] = Value::String(input);
    let response = list(api, market, Some((&v["revision"], a))).await?;
    let ack = Line::auxiliary(&response["attributes"], 1);
    let page = if items(&response).next().is_none() {
        more(api, market, &response).await?
    } else {
        response
    };
    requested(api, market, &page, &[], ack).await
}
async fn requested(
    api: &ApiClient,
    market: &str,
    page: &Value,
    previous: &[String],
    ack: Option<Line>,
) -> Result<Page> {
    let mut lines: Vec<_> = ack.into_iter().map(|l| (0, l)).collect();
    let mut uris = Vec::new();
    let mut ids = Vec::new();
    for item in items(page).take(100) {
        let attrs = &item["attributes"];
        let Some(uri) = song(item) else { continue };
        let id = attrs["itemId"].as_str().unwrap_or(&uri).to_owned();
        let seen = previous.contains(&id);
        ids.push(id);
        if seen {
            continue;
        }
        let i = uris.len() * 3;
        uris.push(uri);
        for (slot, pos) in [(1, i + 1), (2, i + 3)] {
            if let Some(line) = Line::auxiliary(attrs, slot) {
                lines.push((pos, line))
            }
        }
    }
    let next = action(&page["contents"], NEXT).map(|action| {
        Cursor(Source::Request {
            revision: page["revision"].clone(),
            action,
            ids,
            market: market.to_owned(),
        })
    });
    assemble(api, uris, lines, next).await
}
impl Cursor {
    pub async fn load(self, api: &ApiClient) -> Result<Page> {
        match self.0 {
            Source::Radio(url) => radio(api, url, None).await,
            Source::Request {
                revision,
                action,
                ids,
                market,
            } => {
                let v = list(api, &market, Some((&revision, action))).await?;
                requested(api, &market, &v, &ids, None).await
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn text_payload() {
        let b = B64
            .decode(B64.decode(payload("  джаз ").unwrap()).unwrap())
            .unwrap();
        assert_eq!(nested(&b, 1), Some("джаз".as_bytes()));
        assert_eq!(first_varint(&parse_fields(&b).unwrap(), 2), Some(2));
        assert!(payload(" ").is_err());
        assert!(payload(&"é".repeat(501)).is_err());
    }
    #[test]
    fn trusted_page() {
        assert!(page_url(&json!({"next_page_url":format!("hm://{SESSION}/abc?page=1")})).is_some());
        assert!(page_url(&json!({"next_page_url":"https://other.invalid"})).is_none());
    }
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "Uses a signed-in Spotify session"]
    async fn live_dj_available() {
        let s = crate::AuthSession::from_default().await.ok().unwrap();
        let api = ApiClient::from_session(&s);
        assert_eq!(available(&api).await, Some(true));
    }
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "Uses a signed-in Spotify Premium session and sends a DJ request"]
    async fn live_dj() {
        let s = crate::AuthSession::from_default().await.ok().unwrap();
        let api = ApiClient::from_session(&s);
        let (_, country) = crate::actions::account_summary(&api).await.ok().unwrap();
        for request_mode in [false, true] {
            let mut page = if request_mode {
                request(&api, &country, "Chill jazz").await
            } else {
                start(&api).await
            }
            .unwrap();
            let mut heard = false;
            for n in 0..2 {
                let voices: Vec<_> = page
                    .tracks
                    .iter()
                    .filter_map(|t| t.narration.as_ref())
                    .collect();
                let decoded = voices
                    .iter()
                    .filter(|c| c.decode().is_ok_and(|d| d.duration_ms() > 100))
                    .count();
                heard |= decoded > 0;
                eprintln!("requested={request_mode} page={n} songs={} voice={} decoded={decoded} missed={} next={}",page.tracks.len()-voices.len(),voices.len(),page.missed_voice,page.next.is_some());
                assert_eq!(decoded, voices.len());
                if n == 0 {
                    page = page.next.unwrap().load(&api).await.unwrap()
                }
            }
            assert!(heard);
        }
    }
}
