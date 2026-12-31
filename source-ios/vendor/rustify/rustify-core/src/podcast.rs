//! Podcast shows and episodes metadata (web-player GraphQL).
//!
//! Audio episodes are playable through the existing PlayPlay Ogg path
//! (`extended-metadata` exposes Ogg 96 kbps for episodes on free accounts).
//! Video-only episodes remain Widevine/MP4 territory.

use crate::catalog::{
    deep_color, image_set_from_sources, strip_html, AlbumRef, ArtistRef, ImageSet, Track,
};
use crate::error::SpotifyError;
use crate::pathfinder::Pathfinder;
use serde_json::{json, Value};

#[derive(Clone, Debug, Default)]
pub struct Show {
    pub uri: String,
    pub name: String,
    pub publisher: String,
    pub description: String,
    pub art: ImageSet,
    pub color: Option<u32>,
    pub media_type: String,
    pub playable: bool,
    pub is_audiobook: bool,
    pub is_podcast: bool,
    /// Out of five, and by how many listeners. `None` while there are too few of them.
    pub rating: Option<(f32, u64)>,
    /// Name and address.
    pub topics: Vec<(String, String)>,
    pub trailer: Option<Box<Episode>>,
}

#[derive(Clone, Debug, Default)]
pub struct Episode {
    pub uri: String,
    pub name: String,
    pub show_uri: String,
    pub show_name: String,
    pub publisher: String,
    pub description: String,
    pub duration_ms: u64,
    pub release_date: String,
    pub art: ImageSet,
    pub color: Option<u32>,
    pub explicit: bool,
    pub playable: bool,
    pub media_types: Vec<String>,
    pub is_video: bool,
    /// Where Spotify has what is said in it.
    pub transcript: Option<String>,
    /// How far the listener came, and whether that was the end.
    pub played_ms: u64,
    pub finished: bool,
}

impl Episode {
    /// Converts the episode into a playable track (the player pipeline keys
    /// audio by URI and supports `spotify:episode:` Ogg downloads).
    pub fn as_track(&self) -> Track {
        let artist = ArtistRef {
            uri: self.show_uri.clone(),
            name: self.show_name.clone(),
        };
        Track {
            uri: self.uri.clone(),
            title: self.name.clone(),
            artists: if self.show_name.is_empty() {
                Vec::new()
            } else {
                vec![artist]
            },
            artist_names: if self.show_name.is_empty() {
                self.publisher.clone()
            } else {
                self.show_name.clone()
            },
            album: if self.show_uri.is_empty() {
                None
            } else {
                Some(AlbumRef {
                    uri: self.show_uri.clone(),
                    name: self.show_name.clone(),
                })
            },
            duration_ms: self.duration_ms,
            art: self.art.clone(),
            color: self.color,
            playable: self.playable,
            explicit: self.explicit,
            track_number: 0,
            disc_number: 0,
            playcount: None,
            added_at: String::new(),
            narration: None,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct ShowPage {
    pub show: Show,
    pub episodes: Vec<Episode>,
    pub total_episodes: u64,
    pub next_offset: Option<u64>,
}

/// What is said in an episode.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Transcript {
    /// Whether the author wrote it. Otherwise a machine did.
    pub by_author: bool,
    pub parts: Vec<Said>,
}

/// One paragraph of a transcript, or the name of who speaks from there on.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Said {
    pub start_ms: u64,
    pub text: String,
    pub is_speaker: bool,
}

struct EpisodeChunk {
    episodes: Vec<Episode>,
    total_episodes: u64,
    next_offset: Option<u64>,
}

/// `(offset, take)` to request from the newest-first episode listing so its
/// reversed slice is the oldest-first page starting at `offset`.
fn oldest_page(total: u64, offset: u64, limit: u64) -> Option<(u64, u64)> {
    if limit == 0 || offset >= total {
        return None;
    }
    Some((total.saturating_sub(offset.saturating_add(limit)), limit.min(total - offset)))
}

fn oldest_first(mut episodes: Vec<Episode>) -> Vec<Episode> {
    episodes.sort_by(|a, b| match (a.release_date.is_empty(), b.release_date.is_empty()) {
        (true, true) => std::cmp::Ordering::Equal,
        (true, false) => std::cmp::Ordering::Greater,
        (false, true) => std::cmp::Ordering::Less,
        (false, false) => a.release_date.cmp(&b.release_date),
    });
    episodes
}

/// Text with its paragraphs. Without the tags alone the sentences of two paragraphs would stick together.
fn paragraphs(html: &str) -> String {
    let mut s = html.replace("</p>", "\n\n").replace("</ul>", "\n").replace("</ol>", "\n").replace("</li>", "\n").replace("<li>", "• ");
    for br in ["<br>", "<br/>", "<br />"] {
        s = s.replace(br, "\n")
    }
    let mut out = String::new();
    let mut empty = 0;
    for line in strip_html(&s).lines().map(str::trim) {
        if line.is_empty() {
            empty += 1;
            continue;
        }
        if !out.is_empty() {
            out.push_str(if empty > 0 { "\n\n" } else { "\n" })
        }
        out.push_str(line);
        empty = 0
    }
    out
}

/// What `v` says about itself, with its paragraphs where they are known.
fn description_of(v: &Value) -> String {
    let said = |key: &str| v.get(key).and_then(Value::as_str).filter(|s| !s.trim().is_empty());
    said("htmlDescription").or_else(|| said("description")).map(paragraphs).unwrap_or_default()
}

const TRANSCRIPTS: &str = "https://spclient.wg.spotify.com/transcript-read-along/v2/episode/";

fn parse_transcript(v: &Value) -> Transcript {
    let mut parts = Vec::new();
    for s in v.get("section").and_then(Value::as_array).into_iter().flatten() {
        let start_ms = s.get("startMs").and_then(Value::as_u64).unwrap_or(0);
        let speaker = s.pointer("/title/title").and_then(Value::as_str);
        let Some(text) = speaker.or_else(|| s.pointer("/text/sentence/text").and_then(Value::as_str)).map(str::trim).filter(|t| !t.is_empty()) else {
            continue;
        };
        parts.push(Said { start_ms, text: text.into(), is_speaker: speaker.is_some() })
    }
    Transcript { by_author: v.get("creatorProvided").and_then(Value::as_bool).unwrap_or(false), parts }
}

/// Loads what is said in an episode from the address that came with it.
pub async fn load_transcript(api: &crate::client::ApiClient, url: &str) -> Result<Transcript, SpotifyError> {
    // The request carries the session, which nobody else may get.
    if !url.starts_with(TRANSCRIPTS) {
        return Err(SpotifyError::Status { status: 0, body: "unknown address of a transcript".into() });
    }
    Ok(parse_transcript(&api.get_json(&format!("{url}?format=json&maxSentenceLength=500&excludeCC=true")).await?))
}

fn parse_show(v: &Value) -> Option<Show> {
    let obj = v.get("podcastUnionV2")?;
    let typename = obj.get("__typename").and_then(|x| x.as_str()).unwrap_or("");
    if typename != "Podcast" && typename != "Audiobook" {
        return None;
    }
    let cover = obj.get("coverArt").unwrap_or(&Value::Null);
    Some(Show {
        uri: obj.get("uri").and_then(|x| x.as_str()).unwrap_or("").to_string(),
        name: obj.get("name").and_then(|x| x.as_str()).unwrap_or("").to_string(),
        publisher: obj
            .pointer("/publisher/name")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string(),
        description: description_of(obj),
        rating: obj.pointer("/rating/averageRating").filter(|r| r.get("showAverage").and_then(Value::as_bool) == Some(true)).and_then(|r| {
            Some((r.get("average")?.as_f64()? as f32, r.get("totalRatings").and_then(Value::as_u64).unwrap_or(0)))
        }),
        topics: obj
            .pointer("/topics/items")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|t| Some((t.get("title")?.as_str()?.to_owned(), t.get("uri")?.as_str()?.to_owned())))
            .collect(),
        trailer: obj.pointer("/trailerV2/data").and_then(parse_episode_data).map(|mut e| {
            // It comes without the podcast it belongs to.
            let text = |key: &str| obj.get(key).and_then(Value::as_str).unwrap_or("").to_owned();
            (e.show_uri, e.show_name) = (text("uri"), text("name"));
            Box::new(e)
        }),
        art: image_set_from_sources(cover),
        color: deep_color(cover),
        media_type: obj
            .get("mediaType")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string(),
        playable: obj
            .pointer("/playability/playable")
            .and_then(|x| x.as_bool())
            .unwrap_or(true),
        is_audiobook: typename == "Audiobook",
        is_podcast: typename == "Podcast",
    })
}

fn parse_episode_data(data: &Value) -> Option<Episode> {
    let typename = data.get("__typename").and_then(|x| x.as_str()).unwrap_or("");
    if typename != "Episode" && typename != "Chapter" {
        return None;
    }
    let uri = data
        .get("uri")
        .and_then(|x| x.as_str())
        .or_else(|| data.get("_uri").and_then(|x| x.as_str()))
        .unwrap_or("")
        .to_string();
    if uri.is_empty() {
        return None;
    }
    let pod = data
        .pointer("/podcastV2/data")
        .filter(|p| !p.is_null())
        .or_else(|| data.pointer("/audiobookV2/data"))
        .unwrap_or(&Value::Null);
    let show_uri = pod
        .get("uri")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    let show_name = pod
        .get("name")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    let publisher = pod
        .pointer("/publisher/name")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    let cover = data
        .get("coverArt")
        .filter(|c| !c.is_null())
        .unwrap_or(&Value::Null);
    let art = image_set_from_sources(cover);
    let color = deep_color(cover);
    let duration_ms = data
        .pointer("/duration/totalMilliseconds")
        .and_then(|x| x.as_u64())
        .unwrap_or(0);
    let release_date = data
        .pointer("/releaseDate/isoString")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    let explicit = data
        .pointer("/contentRating/label")
        .and_then(|x| x.as_str())
        .map(|l| l.eq_ignore_ascii_case("EXPLICIT"))
        .unwrap_or(false);
    let playable = data
        .pointer("/playability/playable")
        .and_then(|x| x.as_bool())
        .unwrap_or(true);
    let media_types: Vec<String> = data
        .get("mediaTypes")
        .and_then(|x| x.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|m| m.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();
    let is_video = media_types.iter().any(|m| m == "VIDEO");
    Some(Episode {
        uri,
        name: data.get("name").and_then(|x| x.as_str()).unwrap_or("").to_string(),
        show_uri,
        show_name,
        publisher,
        description: description_of(data),
        transcript: data
            .pointer("/transcripts/items")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|t| t.get("readAlongUrlV2").and_then(Value::as_str))
            .find(|u| u.starts_with(TRANSCRIPTS))
            .map(str::to_owned),
        duration_ms,
        release_date,
        art,
        color,
        explicit,
        playable,
        media_types,
        is_video,
        played_ms: data.pointer("/playedState/playPositionMilliseconds").and_then(Value::as_u64).unwrap_or(0),
        finished: data.pointer("/playedState/state").and_then(Value::as_str) == Some("COMPLETED"),
    })
}

/// Loads one episode/chapter by URI (`spotify:episode:...`).
pub async fn load_episode(pf: &Pathfinder, uri: &str) -> Result<Episode, SpotifyError> {
    let v = pf
        .web(
            "getEpisodeOrChapter",
            json!({ "uri": uri, "includeEpisodeContentRatingsV2": false }),
        )
        .await?;
    let data = v
        .pointer("/data/episodeUnionV2")
        .ok_or_else(|| SpotifyError::Status {
            status: 200,
            body: "getEpisodeOrChapter returned no episode".into(),
        })?;
    parse_episode_data(data).ok_or_else(|| SpotifyError::Status {
        status: 200,
        body: "episode response has unexpected type".into(),
    })
}

/// What Spotify answers for a podcast and its newest episode, word for word, with the start of the
/// transcript. For a look at what a page could show.
#[cfg(feature = "lab")]
pub async fn report(pf: &Pathfinder, sp: &crate::spclient::SpClient, uri: &str) -> Value {
    let flags = |more: Value| {
        let mut v = json!({ "uri": uri, "includeEpisodeContentRatingsV2": false });
        v.as_object_mut().unwrap().extend(more.as_object().cloned().unwrap_or_default());
        v
    };
    let said = |r: Result<Value, SpotifyError>| r.unwrap_or_else(|e| json!(e.to_string()));
    let show = said(pf.web("queryShowMetadataV2", flags(json!({ "includeContentCapabilityTrait": false }))).await);
    let list = said(pf.web("queryPodcastEpisodes", flags(json!({ "offset": 0, "limit": 2 }))).await);
    let first = list.pointer("/data/podcastUnionV2/episodesV2/items/0/entity/data/uri").and_then(Value::as_str).unwrap_or("");
    let episode = said(pf.web("getEpisodeOrChapter", json!({ "uri": first, "includeEpisodeContentRatingsV2": false })).await);
    let mut transcripts = Vec::new();
    for t in episode.pointer("/data/episodeUnionV2/transcripts/items").and_then(Value::as_array).into_iter().flatten() {
        if let Some(url) = t.get("readAlongUrlV2").and_then(Value::as_str).filter(|u| u.starts_with("https://spclient.wg.spotify.com/transcript-read-along/v2/")) {
            let url = format!("{url}{}format=json&maxSentenceLength=500&excludeCC=true", if url.contains('?') { '&' } else { '?' });
            let text = match sp.api().get_json(&url).await {
                Ok(v) => v.to_string().chars().take(4000).collect(),
                Err(e) => e.to_string(),
            };
            transcripts.push(json!(text))
        }
    }
    json!({ "show": show, "list": list, "episode": episode, "transcripts": transcripts })
}

async fn load_show_metadata(pf: &Pathfinder, uri: &str) -> Result<Show, SpotifyError> {
    let meta = pf
        .web(
            "queryShowMetadataV2",
            json!({
                "uri": uri,
                "includeContentCapabilityTrait": false,
                "includeEpisodeContentRatingsV2": false
            }),
        )
        .await?;
    parse_show(meta.get("data").unwrap_or(&Value::Null)).ok_or_else(|| {
        SpotifyError::Status {
            status: 200,
            body: "queryShowMetadataV2 returned no Podcast/Audiobook".into(),
        }
    })
}

fn parse_episode_page(page_val: &Value) -> EpisodeChunk {
    let total_episodes = page_val
        .get("totalCount")
        .and_then(|x| x.as_u64())
        .unwrap_or(0);
    let next_offset = page_val
        .pointer("/pagingInfo/nextOffset")
        .and_then(|x| x.as_u64());
    let mut episodes = Vec::new();
    if let Some(items) = page_val.get("items").and_then(|x| x.as_array()) {
        for it in items {
            if let Some(ep) = it.pointer("/entity/data").and_then(parse_episode_data) {
                episodes.push(ep);
            }
        }
    }
    EpisodeChunk {
        episodes,
        total_episodes,
        next_offset,
    }
}

async fn load_episode_chunk(
    pf: &Pathfinder,
    uri: &str,
    show: &Show,
    offset: u64,
    limit: u64,
) -> Result<EpisodeChunk, SpotifyError> {
    let (op, page_pointer) = if show.is_audiobook {
        ("queryBookChapters", "/data/podcastUnionV2/chaptersV2")
    } else if show.is_podcast {
        ("queryPodcastEpisodes", "/data/podcastUnionV2/episodesV2")
    } else {
        return Ok(EpisodeChunk {
            episodes: Vec::new(),
            total_episodes: 0,
            next_offset: None,
        });
    };
    let eps = pf
        .web(
            op,
            json!({
                "uri": uri,
                "offset": offset,
                "limit": limit,
                "includeEpisodeContentRatingsV2": false
            }),
        )
        .await?;
    let page_val = eps.pointer(page_pointer).unwrap_or(&Value::Null);
    Ok(parse_episode_page(page_val))
}

/// Loads a podcast/audiobook show metadata and a page of its episodes.
/// `limit == 0` loads only show metadata.
pub async fn load_show(
    pf: &Pathfinder,
    uri: &str,
    offset: u64,
    limit: u64,
) -> Result<ShowPage, SpotifyError> {
    let show = load_show_metadata(pf, uri).await?;
    let mut page = ShowPage {
        show,
        ..Default::default()
    };
    if limit == 0 || (!page.show.is_audiobook && !page.show.is_podcast) {
        return Ok(page);
    }
    let chunk = load_episode_chunk(pf, uri, &page.show, offset, limit).await?;
    page.total_episodes = chunk.total_episodes;
    page.next_offset = chunk.next_offset;
    page.episodes = chunk.episodes;
    Ok(page)
}

/// Loads a podcast's episodes oldest first. `offset` and `limit` page through
/// the ascending list, so `offset == 0` starts with the oldest episode.
/// Audiobooks keep the catalog chapter order.
pub async fn load_show_oldest(
    pf: &Pathfinder,
    uri: &str,
    offset: u64,
    limit: u64,
) -> Result<ShowPage, SpotifyError> {
    let show = load_show_metadata(pf, uri).await?;
    let mut page = ShowPage {
        show,
        ..Default::default()
    };
    if limit == 0 || (!page.show.is_audiobook && !page.show.is_podcast) {
        return Ok(page);
    }
    if page.show.is_audiobook {
        let chunk = load_episode_chunk(pf, uri, &page.show, offset, limit).await?;
        page.total_episodes = chunk.total_episodes;
        page.next_offset = chunk.next_offset;
        page.episodes = chunk.episodes;
        return Ok(page);
    }
    let probe = load_episode_chunk(pf, uri, &page.show, 0, if offset == 0 { limit } else { 1 }).await?;
    page.total_episodes = probe.total_episodes;
    let Some((server_offset, take)) = oldest_page(page.total_episodes, offset, limit) else {
        return Ok(page);
    };
    page.episodes = if offset == 0 && take == page.total_episodes {
        oldest_first(probe.episodes)
    } else {
        let chunk = load_episode_chunk(pf, uri, &page.show, server_offset, take).await?;
        oldest_first(chunk.episodes)
    };
    page.next_offset = (offset.saturating_add(take) < page.total_episodes).then_some(offset.saturating_add(take));
    Ok(page)
}

/// Convenience wrapper loading the latest `limit` episodes of a show.
pub async fn load_show_episodes(
    pf: &Pathfinder,
    uri: &str,
    limit: u64,
) -> Result<ShowPage, SpotifyError> {
    load_show(pf, uri, 0, limit).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_description_keeps_its_paragraphs() {
        let v = json!({"description": "One.Two", "htmlDescription": "<p>One &amp; more.</p><p>Two<br/>lines</p><ul><li>a</li><li>b</li></ul><p></p>"});
        assert_eq!(description_of(&v), "One & more.\n\nTwo\nlines\n\n• a\n• b");
        assert_eq!(description_of(&json!({"description": "Only this", "htmlDescription": ""})), "Only this");
    }

    #[test]
    fn a_show_has_its_rating_topics_and_trailer() {
        let show = |average: bool| {
            parse_show(&json!({"podcastUnionV2": {
                "__typename": "Podcast", "uri": "spotify:show:a", "name": "A",
                "rating": {"averageRating": {"average": 4.87, "showAverage": average, "totalRatings": 30}},
                "topics": {"items": [{"title": "Careers", "uri": "spotify:genre:c"}]},
                "trailerV2": {"data": {"__typename": "Episode", "uri": "spotify:episode:t", "name": "T", "duration": {"totalMilliseconds": 53405}}}
            }}))
            .unwrap()
        };
        let s = show(true);
        assert_eq!((s.rating, s.topics.len()), (Some((4.87, 30)), 1));
        assert_eq!(s.trailer.map(|t| (t.name.clone(), t.show_name.clone(), t.duration_ms)), Some(("T".into(), "A".into(), 53405)));
        assert_eq!(show(false).rating, None);
    }

    #[test]
    fn a_transcript_says_who_speaks() {
        let t = parse_transcript(&json!({"section": [
            {"startMs": 310, "title": {"title": "Speaker 1"}},
            {"startMs": 310, "text": {"sentence": {"startMs": 310, "text": "Hello."}}},
            {"startMs": 900, "musicTrack": {"uri": "spotify:track:x"}}
        ]}));
        let said = |text: &str, is_speaker| Said { start_ms: 310, text: text.into(), is_speaker };
        assert_eq!(t, Transcript { by_author: false, parts: vec![said("Speaker 1", true), said("Hello.", false)] });
        let e = |url: &str| parse_episode_data(&json!({"__typename": "Episode", "uri": "spotify:episode:a", "transcripts": {"items": [{"readAlongUrlV2": url}]}})).unwrap().transcript;
        assert!(e("https://spclient.wg.spotify.com/transcript-read-along/v2/episode/a").is_some());
        assert_eq!(e("https://example.com/transcript-read-along/v2/episode/a"), None, "the session goes nowhere else");
    }

    #[test]
    fn an_episode_knows_how_far_it_was_played() {
        let e = |state: Value| {
            let e = parse_episode_data(&json!({"__typename": "Episode", "uri": "spotify:episode:a", "playedState": state})).unwrap();
            (e.played_ms, e.finished)
        };
        assert_eq!(e(json!({"playPositionMilliseconds": 0, "state": "NOT_STARTED"})), (0, false));
        assert_eq!(e(json!({"playPositionMilliseconds": 61_000, "state": "IN_PROGRESS"})), (61_000, false));
        assert_eq!(e(json!({"playPositionMilliseconds": 0, "state": "COMPLETED"})), (0, true));
        assert_eq!(e(Value::Null), (0, false));
    }

    fn ep(uri: &str, date: &str) -> Episode {
        Episode {
            uri: uri.into(),
            release_date: date.into(),
            ..Default::default()
        }
    }

    #[test]
    fn oldest_pages_map_to_the_tail_of_the_newest_first_listing() {
        assert_eq!(oldest_page(100, 0, 40), Some((60, 40)));
        assert_eq!(oldest_page(100, 40, 40), Some((20, 40)));
        assert_eq!(oldest_page(100, 80, 40), Some((0, 20)));
        assert_eq!(oldest_page(6, 0, 40), Some((0, 6)));
        assert_eq!(oldest_page(100, 100, 40), None);
        assert_eq!(oldest_page(0, 0, 40), None);
    }

    #[test]
    fn episodes_sort_oldest_first_with_undated_last() {
        let eps = vec![
            ep("c", "2026-12-03T00:00:00Z"),
            ep("none", ""),
            ep("a", "2026-10-01T00:00:00Z"),
            ep("b", "2026-11-02T00:00:00Z"),
        ];
        let order: Vec<_> = oldest_first(eps).into_iter().map(|e| e.uri).collect();
        assert_eq!(order, ["a", "b", "c", "none"]);
    }
}
