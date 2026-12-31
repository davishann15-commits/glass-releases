//! The chips above the liked songs: moods and genres that Spotify finds among them, and the tags of the
//! songs that those are matched with.

use crate::mix::entries;
use crate::proto::{first_bytes, parse_fields};
use crate::{SpClient, SpotifyError};
use rustify_proto::endpoints::SPCLIENT_BASE;
use serde_json::Value;
use std::collections::HashMap;

/// Kind of `extended-metadata` with the tags of a song.
const DESCRIPTORS: u64 = 6;
/// Songs per request for tags.
pub const TAG_BATCH: usize = 300;

/// One chip: its name in the language of the account, and what it looks for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Mood {
    pub title: String,
    pub query: String,
}
impl Mood {
    /// What it looks for. The query is read here, once for all songs.
    pub fn wanted(&self) -> Wanted {
        Wanted::read(&self.query)
    }
}
/// The tags that a chip looks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Wanted {
    Tag(String),
    All(Vec<Wanted>),
    Any(Vec<Wanted>),
}
impl Wanted {
    fn read(query: &str) -> Self {
        let query = query.trim();
        for (word, join) in [(" OR ", Self::Any as fn(Vec<Self>) -> Self), (" AND ", Self::All)] {
            let parts = split_outside(query, word);
            if parts.len() > 1 {
                return join(parts.into_iter().map(Self::read).collect());
            }
        }
        if let Some(inside) = query.strip_prefix('(').and_then(|q| q.strip_suffix(')')) {
            return Self::read(inside);
        }
        Self::Tag(query.strip_prefix("tags contains ").unwrap_or(query).trim().trim_matches(['"', '\'']).into())
    }
    /// Whether a song with these tags belongs to it.
    pub fn fits(&self, tags: &[String]) -> bool {
        match self {
            Self::Tag(tag) => !tag.is_empty() && tags.iter().any(|t| t.eq_ignore_ascii_case(tag)),
            Self::All(all) => all.iter().all(|w| w.fits(tags)),
            Self::Any(any) => any.iter().any(|w| w.fits(tags)),
        }
    }
}
/// The parts of a query between the words that stand in no brackets.
fn split_outside<'a>(query: &'a str, word: &str) -> Vec<&'a str> {
    let (mut parts, mut from, mut depth) = (Vec::new(), 0, 0);
    for (at, c) in query.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ if depth == 0 && at >= from && query[at..].starts_with(word) => {
                parts.push(&query[from..at]);
                from = at + word.len()
            }
            _ => (),
        }
    }
    parts.push(&query[from..]);
    parts
}

fn parse_moods(v: &Value) -> Vec<Mood> {
    let text = |f: &Value, key: &str| f.get(key).and_then(Value::as_str).unwrap_or_default().to_string();
    let all = v.get("contentFilters").and_then(Value::as_array).into_iter().flatten();
    all.map(|f| Mood { title: text(f, "title"), query: text(f, "query") }).filter(|m| !m.title.is_empty() && !m.query.is_empty()).collect()
}

fn parse_tags(value: &[u8]) -> Vec<String> {
    let all = parse_fields(value).unwrap_or_default().into_iter().filter(|f| f.num == 1 && f.wire == 2);
    all.filter_map(|f| Some(String::from_utf8_lossy(first_bytes(&parse_fields(f.bytes).ok()?, 1)?).into_owned())).collect()
}

impl SpClient {
    /// The chips for the liked songs of this account, in the order of Spotify.
    pub async fn liked_moods(&self) -> Result<Vec<Mood>, SpotifyError> {
        Ok(parse_moods(&self.api.get_json(&format!("{SPCLIENT_BASE}/content-filter/v1/liked-songs?subjective=true")).await?))
    }
    /// The tags of up to [`TAG_BATCH`] songs. A song without any is there too.
    pub async fn tags(&self, uris: &[String]) -> Result<HashMap<String, Vec<String>>, SpotifyError> {
        let raw = self.extended_metadata(uris, DESCRIPTORS).await?;
        let mut all: HashMap<_, _> = uris.iter().map(|u| (u.clone(), Vec::new())).collect();
        all.extend(entries(&raw)?.into_iter().map(|(uri, value)| (uri, parse_tags(value))));
        Ok(all)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::{field_bytes, field_string};
    use serde_json::json;

    #[test]
    fn chips_find_songs_by_their_tags() {
        let moods = parse_moods(&json!({"contentFilters": [
            {"title": "Sad", "query": "tags contains sad"},
            {"title": "Alternative Pop", "query": "tags contains alternative pop"},
            {"title": "Loud", "query": "tags contains \"metal\" OR tags contains \"punk\""},
            {"title": "", "query": "tags contains x"}
        ]}));
        assert_eq!(moods.iter().map(|m| m.title.as_str()).collect::<Vec<_>>(), ["Sad", "Alternative Pop", "Loud"]);
        let mut value = Vec::new();
        for tag in ["Sad", "alternative pop"] {
            let mut one = Vec::new();
            field_string(&mut one, 1, tag);
            field_bytes(&mut value, 1, &one);
        }
        let tags = parse_tags(&value);
        assert_eq!(tags, ["Sad", "alternative pop"]);
        assert_eq!(moods.iter().map(|m| m.wanted().fits(&tags)).collect::<Vec<_>>(), [true, true, false]);
        assert!(moods[2].wanted().fits(&["punk".into()]));
        assert!(!moods[0].wanted().fits(&["sadcore".into()]) && !moods[0].wanted().fits(&[]));
    }
    #[test]
    fn brackets_hold_a_query_together() {
        let fits = |query: &str, tags: &[&str]| Wanted::read(query).fits(&tags.iter().map(|t| t.to_string()).collect::<Vec<_>>());
        let both = "(tags contains \"metal\" OR tags contains \"punk\") AND tags contains live";
        assert!(fits(both, &["punk", "live"]) && !fits(both, &["metal"]) && !fits(both, &["live"]));
        let either = "tags contains metal OR (tags contains punk AND tags contains live)";
        assert!(fits(either, &["metal"]) && fits(either, &["punk", "live"]) && !fits(either, &["punk"]));
        assert!(fits("(tags contains a) AND (tags contains b)", &["a", "b"]) && !fits("", &["a"]));
    }
}
