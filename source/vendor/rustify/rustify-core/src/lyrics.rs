//! Lyrics from Spotify and from LRCLIB, which often knows when each word is sung.

use crate::catalog::load_track;
use crate::client::ApiClient;
use crate::error::SpotifyError;
use crate::lyrics_timing::mend;
use crate::Pathfinder;
use quick_xml::events::Event;
use quick_xml::{Reader, XmlVersion};
use rustify_proto::endpoints::SPCLIENT_BASE;
use serde_json::Value;
use std::time::Duration;

/// LRCLIB asks clients to say who they are.
const LRCLIB_AGENT: &str = concat!("Rustify/", env!("CARGO_PKG_VERSION"), " (https://github.com/Davidonchik/rustify)");
/// How long LRCLIB may still take once Spotify has answered, with lyrics and without.
const LRCLIB_WAIT: [Duration; 2] = [Duration::from_millis(1500), Duration::from_secs(5)];
/// How long its other records may still take once the best one is there.
const LRCLIB_MORE: Duration = Duration::from_millis(400);

/// Anybody can write lyrics for LRCLIB, and the views go through all of them again and again. No song
/// has more lines or letters in one, or is longer than a day.
const MOST_LINES: usize = 2048;
const MOST_LETTERS: usize = 512;
const LONGEST_MS: u64 = 86_400_000;

#[derive(Clone, Debug, Default)]
pub struct LyricLine {
    pub start_ms: u64,
    pub end_ms: Option<u64>,
    pub words: String,
    pub syllables: Vec<Syllable>,
}

#[derive(Clone, Debug)]
pub struct Syllable {
    /// Byte offset in LyricLine::words, matching the text shaper.
    pub start: usize,
    pub start_ms: u64,
    pub end_ms: Option<u64>,
}

fn number(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| value.as_str()?.parse().ok())
}

// Reject incomplete timing data as a unit: an incorrect character count
// would shift every subsequent highlight, especially for non-ASCII text.
fn parse_syllables(
    line: &Value,
    words: &str,
    from: u64,
    until: Option<u64>,
) -> Option<Vec<Syllable>> {
    let parts = line.get("syllables")?.as_array()?;
    let mut cues = Vec::with_capacity(parts.len());
    let mut chars = words.chars();
    let mut last = from;
    for (index, part) in parts.iter().enumerate() {
        let start_ms = number(part.get("startTimeMs")?)?;
        if start_ms < last
            || (index > 0 && start_ms == last)
            || until.is_some_and(|t| start_ms >= t)
        {
            return None;
        }
        let end_ms = part
            .get("endTimeMs")
            .and_then(number)
            .filter(|&t| t > start_ms);
        let count = usize::try_from(number(part.get("numChars")?)?).ok()?;
        let start = words.len() - chars.as_str().len();
        chars.nth(count.checked_sub(1)?)?;
        cues.push(Syllable {
            start,
            start_ms,
            end_ms,
        });
        last = start_ms;
    }
    chars.as_str().trim().is_empty().then_some(cues)
}

#[derive(Clone, Debug, Default)]
pub struct Lyrics {
    pub sync_type: String,
    pub lines: Vec<LyricLine>,
    pub provider: Option<String>,
    pub provider_display_name: Option<String>,
    pub language: Option<String>,
    pub is_rtl: bool,
}

fn xml_name(name: &[u8]) -> &[u8] {
    name.rsplit(|b| *b == b':').next().unwrap_or(name)
}

fn push_openlyrics_line(lines: &mut Vec<LyricLine>, text: &mut String) {
    let words = text.trim().to_owned();
    text.clear();
    if !words.is_empty() {
        lines.push(LyricLine {
            words,
            ..Default::default()
        });
    }
}

/// Parse an OpenLyrics 0.6–0.9 XML song into the plain-line lyrics model.
/// Chords and comments are presentation metadata and are intentionally omitted.
pub fn parse_openlyrics(bytes: &[u8]) -> Option<Lyrics> {
    if bytes.len() > 128 * 1024 {
        return None;
    }
    let mut reader = Reader::from_reader(bytes);
    reader.config_mut().trim_text(false);
    let mut buf = Vec::new();
    let mut lines = Vec::new();
    let mut text = String::new();
    let mut in_lyrics = false;
    let mut in_lines = false;
    let mut ignored = 0usize;
    let mut language = None;
    let mut root_seen = false;
    loop {
        match reader.read_event_into(&mut buf).ok()? {
            Event::Start(event) => {
                let qname = event.name();
                let name = xml_name(qname.as_ref());
                if !root_seen && name != b"song" { return None }
                match name {
                    b"song" if !root_seen => {
                        root_seen = true;
                        language = event
                            .attributes()
                            .flatten()
                            .find(|a| xml_name(a.key.as_ref()) == b"lang")
                            .and_then(|a| {
                                a.decoded_and_normalized_value(
                                    XmlVersion::Implicit1_0,
                                    reader.decoder(),
                                )
                                    .ok()
                                    .map(|v| v.into_owned())
                            });
                    }
                    b"lyrics" => in_lyrics = true,
                    b"lines" if in_lyrics => {
                        in_lines = true;
                        text.clear();
                    }
                    b"br" if in_lines && ignored == 0 => {
                        push_openlyrics_line(&mut lines, &mut text);
                    }
                    b"comment" | b"chord" if in_lines => ignored += 1,
                    _ => (),
                }
            }
            Event::Empty(event) => {
                let qname = event.name();
                let name = xml_name(qname.as_ref());
                if name == b"br" && in_lines && ignored == 0 {
                    push_openlyrics_line(&mut lines, &mut text);
                }
            }
            Event::Text(event) if in_lines && ignored == 0 => {
                let decoded = event.decode().ok()?;
                text.push_str(&quick_xml::escape::unescape(&decoded).ok()?);
            }
            Event::GeneralRef(event) if in_lines && ignored == 0 => {
                let reference = format!("&{};", event.decode().ok()?);
                text.push_str(&quick_xml::escape::unescape(&reference).ok()?);
            }
            Event::CData(event) if in_lines && ignored == 0 => {
                text.push_str(&String::from_utf8_lossy(event.as_ref()));
            }
            Event::End(event) => {
                let qname = event.name();
                let name = xml_name(qname.as_ref());
                match name {
                    b"lines" if in_lines => {
                        push_openlyrics_line(&mut lines, &mut text);
                        in_lines = false;
                    }
                    b"comment" | b"chord" if ignored > 0 => ignored -= 1,
                    b"lyrics" => in_lyrics = false,
                    _ => (),
                }
            }
            Event::Eof => break,
            _ => (),
        }
        buf.clear();
    }
    lines.truncate(MOST_LINES);
    (root_seen && !lines.is_empty()).then_some(Lyrics {
        sync_type: "UNSYNCED".into(),
        lines,
        provider: Some("openlyrics".into()),
        provider_display_name: Some("OpenLyrics".into()),
        language,
        ..Default::default()
    })
}

pub fn parse_lyrics(v: &Value) -> Option<Lyrics> {
    let l = v.get("lyrics")?;
    let sync_type = l
        .get("syncType")
        .and_then(|s| s.as_str())
        .unwrap_or("UNSYNCED")
        .to_string();
    let mut lines = Vec::new();
    if let Some(arr) = l.get("lines").and_then(|x| x.as_array()) {
        for line in arr {
            let words = line
                .get("words")
                .and_then(|w| w.as_str())
                .unwrap_or("")
                .to_string();
            let start_ms = line.get("startTimeMs").and_then(number).unwrap_or(0);
            let end_ms = line
                .get("endTimeMs")
                .and_then(number)
                .filter(|&x| x > start_ms);
            lines.push(LyricLine {
                start_ms,
                end_ms,
                syllables: parse_syllables(line, &words, start_ms, end_ms).unwrap_or_default(),
                words,
            });
        }
    }
    Some(Lyrics {
        sync_type,
        lines,
        provider: l.get("provider").and_then(|x| x.as_str()).map(String::from),
        provider_display_name: l
            .get("providerDisplayName")
            .and_then(|x| x.as_str())
            .map(String::from),
        language: l.get("language").and_then(|x| x.as_str()).map(String::from),
        is_rtl: l
            .get("isRtlLanguage")
            .and_then(|x| x.as_bool())
            .unwrap_or(false),
    })
}

fn parse_lrc_timestamp(s: &str) -> Option<u64> {
    let (m, seconds) = s.split_once(':')?;
    let (sec, frac) = seconds.split_once('.').unwrap_or((seconds, ""));
    if m.is_empty() || sec.is_empty() || frac.len() > 3 || !m.bytes().chain(sec.bytes()).chain(frac.bytes()).all(|b| b.is_ascii_digit()) {
        return None;
    }
    let (m, sec) = (m.parse::<u64>().ok()?, sec.parse::<u64>().ok()?);
    if m > 1440 || sec >= 60 {
        return None;
    }
    let ms = if frac.is_empty() { 0 } else { frac.parse::<u64>().ok()? * 10u64.pow(3 - frac.len() as u32) };
    let t = m * 60_000 + sec * 1000 + ms;
    (t <= LONGEST_MS).then_some(t)
}

/// Splits a line of an enhanced LRC at its word tags, `<00:12.34>`. `None` if it has none.
fn split_word_tags(line: &str, line_ms: u64) -> Option<(String, Vec<LyricLine>)> {
    let joined = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut parts = vec![LyricLine { start_ms: line_ms, ..Default::default() }];
    let (mut text, mut rest) = (String::new(), line);
    while let Some((before, after)) = rest.split_once('<') {
        parts.last_mut()?.words.push_str(before);
        text.push_str(before);
        // The longest time is `1440:00.000`. Looking for the end in the whole rest of the line takes too
        // long when the line is full of `<`.
        let end = after.bytes().take(16).position(|b| b == b'>');
        let tag = end.and_then(|end| Some((parse_lrc_timestamp(&after[..end])?, &after[end + 1..])));
        if let Some((start_ms, next)) = tag {
            parts.push(LyricLine { start_ms, ..Default::default() });
            rest = next;
        } else {
            // An ordinary `<`, as in "I <3 you".
            parts.last_mut()?.words.push('<');
            text.push('<');
            rest = after;
        }
    }
    if parts.len() == 1 {
        return None;
    }
    parts.last_mut()?.words.push_str(rest);
    text.push_str(rest);
    for n in 0..parts.len() {
        parts[n].words = joined(&parts[n].words);
        // A tag without a word says when the word before it ends.
        if n > 0 && parts[n].words.is_empty() {
            parts[n - 1].end_ms = Some(parts[n].start_ms);
        }
    }
    Some((joined(&text), parts))
}

/// Lyrics from an LRC file, or from plain text when they are not `timed`.
pub fn parse_lrc(timed: bool, bytes: &[u8]) -> Option<Lyrics> {
    if bytes.len() > 128 * 1024 {
        return None;
    }
    let text = std::str::from_utf8(bytes).ok()?.trim_start_matches('\u{feff}');
    if text.trim_start().starts_with('<') {
        let mut reader = Reader::from_reader(text.as_bytes());
        loop {
            match reader.read_event() {
                Ok(Event::Decl(_) | Event::Comment(_) | Event::PI(_) | Event::DocType(_)) => (),
                Ok(Event::Text(t)) if t.as_ref().iter().all(u8::is_ascii_whitespace) => (),
                Ok(Event::Start(e)) if xml_name(e.name().as_ref()) == b"song" => return parse_openlyrics(bytes),
                _ => break,
            }
        }
    }
    let (mut lines, mut plain) = (Vec::new(), Vec::new());
    let mut offset = 0;
    for raw in text.lines().take(MOST_LINES) {
        let mut rest = raw.trim();
        if rest.is_empty() {
            continue;
        }
        // A line that repeats carries all of its times.
        let mut stamps = Vec::new();
        while timed && stamps.len() < 16 {
            let Some((tag, next)) = rest.strip_prefix('[').and_then(|r| r.split_once(']')) else { break };
            let Some(ms) = parse_lrc_timestamp(tag) else { break };
            stamps.push(ms);
            rest = next.trim_start();
        }
        if let Some((_, ms)) = rest.strip_prefix('[').and_then(|r| r.strip_suffix(']')?.split_once(':')).filter(|(key, _)| timed && key.trim().eq_ignore_ascii_case("offset")) {
            offset = ms.trim().parse::<i32>().unwrap_or(0);
        }
        let tagged = stamps.first().and_then(|&ms| split_word_tags(rest, ms));
        let words: String = tagged.as_ref().map_or(rest, |(text, _)| text).chars().take(MOST_LETTERS).collect();
        // Word times belong to one moment of the song, so a line that repeats goes without them.
        let syllables = tagged.filter(|_| stamps.len() == 1).and_then(|(_, parts)| cues(&words, &parts)).filter(|c| c.first().is_some_and(|c| c.start_ms >= stamps[0])).unwrap_or_default();
        if !stamps.is_empty() {
            let room = MOST_LINES - lines.len();
            lines.extend(stamps.into_iter().take(room).map(|start_ms| LyricLine { start_ms, words: words.clone(), syllables: syllables.clone(), ..Default::default() }));
        } else if (!timed || !raw.trim_start().starts_with('[')) && !words.is_empty() {
            plain.push(LyricLine { words, ..Default::default() });
        }
    }
    let synced = !lines.is_empty();
    if synced {
        // A positive offset makes the lyrics come sooner.
        let shift = |ms: &mut u64| *ms = ms.saturating_add_signed(-i64::from(offset));
        for line in &mut lines {
            shift(&mut line.start_ms);
            for cue in &mut line.syllables {
                shift(&mut cue.start_ms);
                cue.end_ms.iter_mut().for_each(shift);
                cue.end_ms = cue.end_ms.filter(|t| *t > cue.start_ms);
            }
        }
        lines.sort_by_key(|l| l.start_ms)
    } else {
        lines = plain
    }
    let sync_type = if synced { "LINE_SYNCED" } else { "UNSYNCED" }.into();
    (!lines.is_empty()).then(|| Lyrics { sync_type, lines, ..Default::default() })
}

/// A YAML string on one line.
fn scalar(s: &str) -> Option<String> {
    if let Some(inner) = s.strip_prefix('\'') {
        let inner = inner.strip_suffix('\'')?;
        return (!inner.replace("''", "").contains('\'')).then(|| inner.replace("''", "'"));
    }
    if s.starts_with('"') {
        return serde_json::from_str(s).ok();
    }
    (!s.starts_with(['|', '>', '&', '*', '!', '[', '{'])).then(|| s.to_owned())
}

/// Times of the words of a line. Some files are timed so badly that most of a line passes at once;
/// such a line is better off without them.
fn cues(text: &str, words: &[LyricLine]) -> Option<Vec<Syllable>> {
    const RUSHED_MS: u64 = 50;
    let mut out: Vec<Syllable> = Vec::with_capacity(words.len());
    let mut at = 0;
    for w in words.iter().filter(|w| !w.words.trim().is_empty()) {
        let word = w.words.trim();
        at = text.len() - text[at..].trim_start().len();
        if !text[at..].starts_with(word) || out.last().is_some_and(|c| c.start_ms > w.start_ms) {
            return None;
        }
        out.push(Syllable { start: at, start_ms: w.start_ms, end_ms: w.end_ms.filter(|t| *t > w.start_ms) });
        at += word.len();
    }
    let rushed = out.windows(2).filter(|w| w[1].start_ms - w[0].start_ms < RUSHED_MS).count();
    (text[at..].trim().is_empty() && rushed * 2 <= out.len()).then_some(out)
}

/// Lines and words of a Lyricsfile, the YAML in which LRCLIB keeps word timings. Reads only the
/// flat form that editors write. For anything else, and for more than a song has, it returns `None`,
/// and the LRC is used instead.
fn parse_lyricsfile(file: &str) -> Option<Vec<LyricLine>> {
    // Every word takes a few lines of the file.
    if file.len() > 1 << 20 {
        return None;
    }
    let time = |value: &str| value.parse().ok().filter(|t| *t <= LONGEST_MS);
    let mut lines: Vec<(LyricLine, Vec<LyricLine>)> = Vec::new();
    let mut margin = None;
    for raw in file.lines().skip_while(|l| l.trim_end() != "lines:").skip(1) {
        let body = raw.trim_start();
        if body.is_empty() {
            continue;
        }
        let indent = raw.len() - body.len();
        let item = body.strip_prefix("- ");
        if indent == 0 && item.is_none() {
            break;
        }
        let margin = *margin.get_or_insert(indent);
        let of_word = indent > margin + if item.is_some() { 0 } else { 2 };
        if item.is_some() && !of_word {
            if lines.len() == MOST_LINES {
                return None;
            }
            lines.push(Default::default())
        }
        let (line, words) = lines.last_mut()?;
        if item.is_some() && of_word {
            words.push(LyricLine::default())
        }
        let target = if of_word { words.last_mut().unwrap_or(line) } else { line };
        let (key, value) = item.unwrap_or(body).split_once(':')?;
        let value = value.trim();
        match key.trim() {
            "text" => target.words = scalar(value).filter(|t| t.chars().nth(MOST_LETTERS).is_none())?,
            "start_ms" => target.start_ms = time(value)?,
            "end_ms" => target.end_ms = time(value),
            _ => (),
        }
    }
    let lines: Vec<_> = lines
        .into_iter()
        .map(|(line, words)| {
            let text = line.words.trim();
            LyricLine { start_ms: line.start_ms, end_ms: line.end_ms.filter(|t| *t > line.start_ms), syllables: cues(text, &words).unwrap_or_default(), words: text.to_owned() }
        })
        .collect();
    (!lines.is_empty() && lines.is_sorted_by_key(|l| l.start_ms)).then_some(lines)
}

fn parse_lrclib(v: &Value) -> Option<Lyrics> {
    let text = |key: &str| v[key].as_str().filter(|s| !s.trim().is_empty());
    let mut l = if v["instrumental"] == true {
        Lyrics::default()
    } else if let Some(lines) = text("lyricsfile").and_then(parse_lyricsfile) {
        Lyrics { sync_type: "LINE_SYNCED".into(), lines, ..Default::default() }
    } else {
        let synced = text("syncedLyrics").and_then(|s| parse_lrc(true, s.as_bytes()));
        synced.or_else(|| parse_lrc(false, text("plainLyrics")?.as_bytes()))?
    };
    l.is_rtl = l.lines.iter().flat_map(|l| l.words.chars()).find(|c| c.is_alphabetic()).is_some_and(|c| ('\u{590}'..='\u{8ff}').contains(&c));
    l.provider_display_name = Some("LRCLIB".into());
    Some(l)
}

fn lrclib_duration_ms(v: &Value) -> Option<u64> {
    let seconds = v
        .get("duration")?
        .as_f64()
        .or_else(|| v.get("duration")?.as_str()?.parse().ok())?;
    (seconds > 0.).then(|| (seconds * 1000.).round() as u64)
}

/// The timed records among search results that fit the track's length, the closest first, and how far
/// off their length is.
fn timed_records(found: &[Value], duration_ms: u64) -> Vec<(u64, Lyrics)> {
    let fits = |v: &Value| {
        let off = lrclib_duration_ms(v).filter(|_| v["instrumental"] != true)?.abs_diff(duration_ms);
        let l = parse_lrclib(v).filter(|l| off <= 2000 && precision(l) >= 2)?;
        Some((std::cmp::Reverse(precision(&l)), off, l))
    };
    let mut out: Vec<_> = found.iter().filter_map(fits).collect();
    out.sort_by_key(|(precision, off, _)| (*precision, *off));
    out.into_iter().map(|(_, off, l)| (off, l)).collect()
}

/// The record that is timed most closely, and all timed ones of the very same recording.
async fn load_lrclib(api: &ApiClient, track_uri: &str) -> Option<(Lyrics, Vec<Lyrics>)> {
    let t = load_track(&Pathfinder::new(api.clone()), track_uri).await.ok()?;
    let artist = t.artists.first().map_or(&t.artist_names, |a| &a.name);
    let seconds = (t.duration_ms as f64 / 1000.).round().to_string();
    let album = t.album.as_ref().map_or("", |a| &a.name);
    let query = [("track_name", t.title.as_str()), ("artist_name", artist), ("album_name", album), ("duration", &seconds)];
    let ask = |url: reqwest::Url| async move {
        let bytes = api.get_public_bytes(url.as_str(), &[("User-Agent", LRCLIB_AGENT)]).await.ok()?;
        serde_json::from_slice::<Value>(&bytes).ok()
    };
    let exact = ask(reqwest::Url::parse_with_params("https://lrclib.net/api/get", query).ok()?);
    // The exact record can be an instrumental or plain entry even when another release of the same
    // song, with the same length, has timed lyrics. The others also tell when one is wrong.
    let search = [("track_name", t.title.as_str()), ("artist_name", artist)];
    let search = ask(reqwest::Url::parse_with_params("https://lrclib.net/api/search", search).ok()?);
    tokio::pin!(exact, search);
    let read = |v: Option<Value>| v.and_then(|v| parse_lrclib(&v));
    let (first, found) = tokio::select! {
        v = &mut exact => {
            let first = read(v);
            let precise = first.as_ref().is_some_and(|l| precision(l) >= 3);
            let found = if precise { tokio::time::timeout(LRCLIB_MORE, search).await.ok().flatten() } else { search.await };
            (first, found)
        }
        found = &mut search => (read(exact.await), found),
    };
    let records = found.as_ref().and_then(Value::as_array).map_or(Vec::new(), |f| timed_records(f, t.duration_ms));
    let best = match (records.first(), first) {
        (Some((_, best)), Some(first)) if precision(best) > precision(&first) => best.clone(),
        (Some((_, best)), None) => best.clone(),
        (_, first) => first?,
    };
    // They are in whole seconds. What is off by more may have another beginning or a longer solo.
    Some((best, records.into_iter().filter(|(off, _)| *off <= 1000).map(|(_, l)| l).collect()))
}

/// How closely lyrics follow the song: not at all, by line, or by word.
fn precision(l: &Lyrics) -> u8 {
    let timed = l.lines.iter().filter(|l| !l.syllables.is_empty()).count();
    match l.sync_type.as_str() {
        _ if l.lines.is_empty() => 0,
        "UNSYNCED" => 1,
        _ if timed * 2 <= l.lines.len() => 2,
        _ => 3,
    }
}

/// Loads the lyrics of a track (`spotify:track:<id>`) from whoever has them timed more closely.
pub async fn load_lyrics(api: &ApiClient, track_uri: &str) -> Result<Lyrics, SpotifyError> {
    let (spotify, lrclib) = (load_spotify(api, track_uri), load_lrclib(api, track_uri));
    tokio::pin!(spotify, lrclib);
    let (spotify, early) = tokio::select! {
        spotify = &mut spotify => (spotify, None),
        lrclib = &mut lrclib => (spotify.await, Some(lrclib)),
    };
    let best = spotify.as_ref().is_ok_and(|l| precision(l) == 3);
    let lrclib = match early {
        Some(lrclib) => lrclib,
        None if best => None,
        None => tokio::time::timeout(LRCLIB_WAIT[spotify.is_err() as usize], lrclib).await.ok().flatten(),
    };
    let (mut best, records) = match (spotify, lrclib) {
        (Ok(a), Some((b, mut records))) if precision(&b) > precision(&a) => {
            records.push(a);
            (b, records)
        }
        (Ok(a), Some((_, records))) => (a, records),
        (Err(_), Some(lrclib)) => lrclib,
        (spotify, None) => (spotify?, Vec::new()),
    };
    mend(&mut best, &records);
    Ok(best)
}

async fn load_spotify(api: &ApiClient, track_uri: &str) -> Result<Lyrics, SpotifyError> {
    let id = track_uri
        .strip_prefix("spotify:track:")
        .unwrap_or(track_uri);
    let url = format!(
        "{SPCLIENT_BASE}/color-lyrics/v2/track/{id}?format=json&vocalRemoval=false&market=from_token"
    );
    let v = api.get_json(&url).await?;
    parse_lyrics(&v).ok_or_else(|| SpotifyError::Status {
        status: 200,
        body: "lyrics response has no `lyrics` field".into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_synced_lyrics() {
        let v = json!({"lyrics": {
            "syncType": "LINE_SYNCED",
            "provider": "musixmatch",
            "providerDisplayName": "Musixmatch",
            "language": "en",
            "isRtlLanguage": false,
            "lines": [
                {"startTimeMs": "1000", "words": "Hello", "endTimeMs": "0"},
                {"startTimeMs": "2500", "words": "World", "endTimeMs": "4000"}
            ]
        }});
        let l = parse_lyrics(&v).unwrap();
        assert_eq!(l.sync_type, "LINE_SYNCED");
        assert_eq!(l.lines.len(), 2);
        assert_eq!(l.lines[0].start_ms, 1000);
        assert_eq!(l.lines[0].end_ms, None);
        assert_eq!(l.lines[1].words, "World");
        assert_eq!(l.lines[1].end_ms, Some(4000));
        assert_eq!(l.provider.as_deref(), Some("musixmatch"));
    }

    #[test]
    fn openlyrics_keeps_named_and_numeric_references() {
        let xml = b"<song><lyrics><verse><lines>A &amp; B &#33; &#xE9;<comment>&amp;</comment></lines></verse></lyrics></song>";
        assert_eq!(parse_openlyrics(xml).unwrap().lines[0].words, "A & B ! \u{e9}");
    }

    #[test]
    fn parses_openlyrics_xml() {
        let xml = br#"<?xml version="1.0"?>
            <song xmlns="http://openlyrics.info/namespace/2009/song" version="0.9" xml:lang="en">
              <properties><titles><title>Grace</title></titles></properties>
              <lyrics><verse name="v1"><lines><chord name="G"/>Amazing <comment>note</comment>grace<br/>How sweet the sound</lines></verse></lyrics>
            </song>"#;
        let l = parse_lrc(false, xml).unwrap();
        assert_eq!(l.sync_type, "UNSYNCED");
        assert_eq!(l.provider_display_name.as_deref(), Some("OpenLyrics"));
        assert_eq!(l.language.as_deref(), Some("en"));
        assert_eq!(l.lines.iter().map(|line| line.words.as_str()).collect::<Vec<_>>(), ["Amazing grace", "How sweet the sound"]);
    }

    #[test]
    fn syllable_offsets_are_utf8_and_bad_cues_fall_back_to_lines() {
        let mut line = json!({"syllables": [
            {"startTimeMs":"1000", "numChars":2},
            {"startTimeMs":1300, "numChars":"2", "endTimeMs":1700}
        ]});
        let parts = parse_syllables(&line, "тест", 1000, None).unwrap();
        assert_eq!(parts[1].start, "те".len());
        assert_eq!(parts[1].end_ms, Some(1700));
        assert!(parse_syllables(&line, "тесто", 1000, None).is_none());
        line["syllables"][1]["startTimeMs"] = json!(999);
        assert!(parse_syllables(&line, "тест", 1000, None).is_none());
    }

    fn lyricsfile(lines: &str) -> Value {
        json!({"hasWordSync": true, "syncedLyrics": "[00:01.00] From the LRC", "lyricsfile": format!("version: '1.0'\nmetadata:\n  title: x\nlines:\n{lines}plain: |\n  - text: no line\n")})
    }

    #[test]
    fn word_timings_are_read_from_both_styles_of_quotes() {
        let single = "- text: Say \"don't\" uh-uh\n  start_ms: 1000\n  end_ms: 3000\n  words:\n  - text: 'Say '\n    start_ms: 1000\n  - text: '\"don''t\" '\n    start_ms: 1400\n  - text: uh-\n    start_ms: 1900\n  - text: uh\n    start_ms: 2200\n";
        let double = "  - text: \"Тёмная ночь \"\n    start_ms: 4000\n    words:\n      - text: \"Тёмная \"\n        start_ms: 4000\n        end_ms: 4300\n      - text: \"ночь \"\n        start_ms: 4400\n    end_ms: 5000\n";
        let l = parse_lrclib(&lyricsfile(single)).unwrap();
        assert_eq!(l.lines[0].words, "Say \"don't\" uh-uh");
        assert_eq!(l.lines[0].syllables.iter().map(|s| (s.start, s.start_ms)).collect::<Vec<_>>(), [(0, 1000), (4, 1400), (12, 1900), (15, 2200)]);
        let l = parse_lrclib(&lyricsfile(double)).unwrap();
        assert_eq!((l.lines.len(), l.lines[0].words.as_str(), l.lines[0].end_ms), (1, "Тёмная ночь", Some(5000)));
        assert_eq!((l.lines[0].syllables[1].start, l.lines[0].syllables[0].end_ms), ("Тёмная ".len(), Some(4300)));
        assert_eq!(precision(&l), 3);
    }

    #[test]
    fn words_that_all_pass_at_once_are_dropped() {
        let starts = [38_400, 41_134, 41_155, 41_182, 41_201];
        let words: String = ["They", "told", "him", "don't", "come"].iter().zip(starts).map(|(w, at)| format!("  - text: \"{w} \"\n    start_ms: {at}\n")).collect();
        let l = parse_lrclib(&lyricsfile(&format!("- text: They told him don't come\n  start_ms: 38400\n  words:\n{words}"))).unwrap();
        assert_eq!((l.lines[0].start_ms, l.lines[0].syllables.len(), precision(&l)), (38_400, 0, 2));
    }

    #[test]
    fn what_the_lyricsfile_parser_cannot_read_comes_from_the_lrc() {
        for lines in ["- text: 'broken over\n    two lines'\n  start_ms: 1\n", "- text: |\n    block\n  start_ms: 1\n", "- text: a\n  start_ms: soon\n", ""] {
            assert_eq!(parse_lrclib(&lyricsfile(lines)).unwrap().lines[0].words, "From the LRC", "{lines:?}");
        }
        assert!(parse_lrclib(&json!({"instrumental": true})).unwrap().lines.is_empty());
        assert!(parse_lrclib(&json!({"instrumental": false, "plainLyrics": null})).is_none());
        assert_eq!(precision(&parse_lrclib(&json!({"plainLyrics": "One\nTwo"})).unwrap()), 1);
    }

    #[test]
    fn a_lyricsfile_has_the_limits_of_a_song() {
        let lines = |n: usize, text: &str, ms: u64| format!("lines:\n{}", format!("- text: {text}\n  start_ms: {ms}\n").repeat(n));
        let read = |file: String| parse_lrclib(&json!({"syncedLyrics": "[00:01.00]From the LRC", "lyricsfile": file})).unwrap();
        for (n, text, ms) in [(MOST_LINES, "a".into(), 0), (1, "я".repeat(MOST_LETTERS), 0), (1, "a".into(), LONGEST_MS)] {
            let l = read(lines(n, &text, ms));
            assert_eq!((l.lines.len(), l.lines[0].words.as_str(), l.lines[0].start_ms), (n, text.as_str(), ms));
        }
        for file in [
            lines(MOST_LINES + 1, "a", 0),
            lines(1, &"я".repeat(MOST_LETTERS + 1), 0),
            lines(1, "a", LONGEST_MS + 1),
            lines(1, "a", 0) + "plain: |\n" + &"  a\n".repeat(1 << 18),
        ] {
            assert_eq!(read(file).lines[0].words, "From the LRC");
        }
        let song = format!("<song><lyrics><verse><lines>{}</lines></verse></lyrics></song>", "a<br/>".repeat(9000));
        assert_eq!(parse_openlyrics(song.as_bytes()).unwrap().lines.len(), MOST_LINES);
    }

    fn starts(line: &LyricLine) -> Vec<(usize, u64, Option<u64>)> {
        line.syllables.iter().map(|s| (s.start, s.start_ms, s.end_ms)).collect()
    }

    #[test]
    fn only_a_song_root_selects_openlyrics() {
        let xml = br#"<?xml version="1.0"?>
            <ol:song xmlns:ol="http://openlyrics.info/namespace/2009/song">
            <ol:lyrics><ol:verse><ol:lines>ABC</ol:lines></ol:verse></ol:lyrics></ol:song>"#;
        assert_eq!(parse_lrc(false, xml).unwrap().lines[0].words, "ABC");
        let line = parse_lrc(true, b"[00:01.00]Test <song> 1").unwrap();
        assert_eq!(line.lines[0].words, "Test <song> 1");
        assert_eq!(line.lines[0].start_ms, 1000);
    }

    #[test]
    fn word_tags_of_an_lrc_become_word_timings() {
        let l = parse_lrc(true, "[00:01.00] <00:01.00> Тёмная <00:01.40> ночь <00:02.10>\n[00:03.00]Hel<00:03.30>lo <00:03.60>you".as_bytes()).unwrap();
        assert_eq!((l.lines[0].words.as_str(), l.lines[1].words.as_str()), ("Тёмная ночь", "Hello you"));
        assert_eq!(starts(&l.lines[0]), [(0, 1000, None), ("Тёмная ".len(), 1400, Some(2100))]);
        assert_eq!(starts(&l.lines[1]), [(0, 3000, None), (3, 3300, None), (6, 3600, None)]);
        assert_eq!(precision(&l), 3);
    }

    #[test]
    fn a_word_tag_ends_close_to_where_it_begins() {
        let l = parse_lrc(true, b"[1439:00.000]<1439:00.000>a <1439:01.000>b").unwrap();
        assert_eq!((l.lines[0].words.as_str(), l.lines[0].syllables.len()), ("a b", 2));
        let l = parse_lrc(true, "[00:01.00]I <3 you, señor, and here it ends > or not".as_bytes()).unwrap();
        assert_eq!(l.lines[0].words, "I <3 you, señor, and here it ends > or not");
        // Well under a second, and over ten when every `<` looks through the whole line.
        let start = std::time::Instant::now();
        assert!(split_word_tags(&"<".repeat(1 << 19), 0).is_none());
        assert!(start.elapsed() < Duration::from_secs(4));
    }

    #[test]
    fn unusable_word_tags_still_leave_clean_lines() {
        // Out of order, before the line, and in a line that repeats.
        for text in ["[00:05.00]<00:05.00>One <00:04.00>two", "[00:05.00]<00:02.00>One <00:05.50>two", "[00:05.00][00:09.00]<00:05.00>One <00:05.50>two"] {
            let l = parse_lrc(true, text.as_bytes()).unwrap();
            assert!(l.lines.iter().all(|l| l.words == "One two" && l.syllables.is_empty()), "{text}");
        }
        for text in ["I <3 you", "a < b > c", "<b>bold</b>", "two  spaces"] {
            assert_eq!(parse_lrc(true, format!("[00:01.00]{text}").as_bytes()).unwrap().lines[0].words, text);
        }
        let long = format!("[00:01.00]<00:01.00>{} <00:02.00>end", "я".repeat(600));
        let l = parse_lrc(true, long.as_bytes()).unwrap();
        assert_eq!((l.lines[0].words.chars().count(), l.lines[0].syllables.len()), (512, 0));
    }

    #[test]
    fn lrc_offset_moves_lines_and_words() {
        let at = |offset: &str| {
            let l = parse_lrc(true, format!("[{offset}]\n[00:01.00]<00:01.00>One <00:01.50>two <00:02.00>\n[00:04.00]Three").as_bytes()).unwrap();
            (l.lines[0].start_ms, starts(&l.lines[0])[1], l.lines[1].start_ms)
        };
        assert_eq!(at("offset:+500"), (500, (4, 1000, Some(1500)), 3500));
        assert_eq!(at("Offset: -250"), (1250, (4, 1750, Some(2250)), 4250));
        assert_eq!(at("offset:3000"), (0, (4, 0, None), 1000));
        for ignored in ["offset:soon", "offset:", "offset:99999999999", "ar:500"] {
            assert_eq!(at(ignored), (1000, (4, 1500, Some(2000)), 4000), "{ignored}");
        }
    }

    #[test]
    fn a_timed_search_record_fills_in_for_a_plain_or_instrumental_one() {
        let records = vec![
            json!({"instrumental": true, "duration": 107.0}),
            json!({"instrumental": false, "duration": 107.0, "syncedLyrics": "[00:01.00] One\n[00:03.00] Two", "plainLyrics": "One\nTwo"}),
            json!({"instrumental": false, "duration": 126.0, "syncedLyrics": "[00:01.00] Other", "plainLyrics": "Other"}),
            json!({"instrumental": false, "duration": 107.0, "plainLyrics": "Untimed"}),
        ];
        let best = |records: &[Value], ms| timed_records(records, ms).into_iter().next().map(|(_, l)| l);
        let l = best(&records, 106_562).unwrap();
        assert_eq!((l.sync_type.as_str(), l.lines.len(), l.lines[0].start_ms), ("LINE_SYNCED", 2, 1000));
        assert_eq!(l.provider_display_name.as_deref(), Some("LRCLIB"));
        assert!(best(&records, 200_000).is_none());
        assert!(best(&records[3..], 106_562).is_none());
    }

    #[test]
    fn overlapping_vocals_keep_their_own_ends() {
        let file = "version: '1.0'\nlines:\n  - text: 'I will follow the river'\n    start_ms: 10000\n    end_ms: 15000\n  - text: 'Follow the river home'\n    start_ms: 12500\n    end_ms: 16500\nplain: |\n  I will follow the river\n  Follow the river home\n";
        let v = json!({"hasWordSync": false, "syncedLyrics": "[00:10.00] I will follow the river\n[00:12.50] Follow the river home", "lyricsfile": file});
        let l = parse_lrclib(&v).unwrap();
        assert_eq!(l.sync_type, "LINE_SYNCED");
        assert_eq!(l.lines.len(), 2);
        assert_eq!((l.lines[0].start_ms, l.lines[0].end_ms), (10_000, Some(15_000)));
        assert_eq!((l.lines[1].start_ms, l.lines[1].end_ms), (12_500, Some(16_500)));
        assert_eq!(l.lines[1].words, "Follow the river home");
    }

    #[test]
    fn lyricsfile_lines_without_words_are_still_read() {
        let file = "version: '1.0'\nlines:\n  - text: 'First line'\n    start_ms: 1000\n    end_ms: 3000\n  - text: 'Second line'\n    start_ms: 4000\nplain: |\n  First line\n  Second line\n";
        let l = parse_lrclib(&json!({"hasWordSync": false, "lyricsfile": file})).unwrap();
        assert_eq!(l.lines.len(), 2);
        assert_eq!((l.lines[0].start_ms, l.lines[0].end_ms, l.lines[1].start_ms, l.lines[1].end_ms), (1000, Some(3000), 4000, None));
    }

    #[test]
    fn missing_lyrics_field_returns_none() {
        assert!(parse_lyrics(&json!({"error": "not found"})).is_none());
    }
}
