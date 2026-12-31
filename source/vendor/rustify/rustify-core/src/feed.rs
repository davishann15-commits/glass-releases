//! Short previews of the songs of an album, an artist or a playlist, one after the other. Spotify calls
//! this the watch feed, and says on the page itself whether there is one.

use crate::canvas::CanvasInfo;
use crate::catalog::{image_set_from_sources, parse_track, ArtistRef, ImageSet, Track};
use crate::client::ApiClient;
use crate::error::SpotifyError;
use crate::pathfinder::{ensure_no_errors, Pathfinder};
use serde_json::{json, Value};

/// Most songs asked for at once, as in the client of Spotify.
const PAGE: u64 = 25;
/// A preview is about half a minute. More than this is something else.
const MAX_AUDIO: usize = 8 * 1024 * 1024;
/// What the addresses of the previews of a genre begin with.
const TAG: &str = "spotify:watch-feed:discovery-feed:";

/// Where the previews of a page are, and the small picture on the button that opens them.
#[derive(Clone, Debug, Default)]
pub struct FeedLink {
    pub uri: String,
    pub art: ImageSet,
}

/// The first artist of a song, as far as the previews show it.
#[derive(Clone, Debug, Default)]
pub struct FeedArtist {
    pub artist: ArtistRef,
    pub art: ImageSet,
    pub listeners: Option<u64>,
}

/// A genre or a mood of a song. It has previews of its own.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FeedTag {
    pub title: String,
    pub uri: String,
}

#[derive(Clone, Debug, Default)]
pub struct Preview {
    pub track: Track,
    /// The address of the sound. Some songs have none.
    pub audio: Option<String>,
    pub canvas: Option<CanvasInfo>,
    /// A still picture of the video.
    pub still: ImageSet,
    pub lead: Option<FeedArtist>,
    pub tags: Vec<FeedTag>,
}

/// What an album, an artist or a playlist in an answer of Spotify says about its previews.
pub(crate) fn link(v: &Value) -> Option<FeedLink> {
    let entry = v.get("watchFeedEntrypoint")?;
    let uri = entry.get("entrypointUri")?.as_str()?;
    let kind = uri.strip_prefix("spotify:watch-feed:")?.split(':').next()?;
    if !["album", "artist", "playlist"].contains(&kind) {
        return None;
    }
    let picture = entry.pointer("/thumbnailImage/data");
    let url = picture.and_then(|p| p.get("imageId")).and_then(Value::as_str).filter(|u| u.starts_with("https://"));
    let art = match url {
        Some(url) => image_set_from_sources(&json!([{ "url": url }])),
        None => picture.map(image_set_from_sources).unwrap_or_default(),
    };
    Some(FeedLink { uri: uri.into(), art })
}

fn preview(track: &Value) -> Option<Preview> {
    let song = parse_track(track, "");
    if !song.uri.starts_with("spotify:track:") {
        return None;
    }
    let text = |v: &Value, key: &str| v.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned);
    let clips = track.pointer("/previews/audioPreviews/items").and_then(Value::as_array);
    let canvas = track.get("canvas").filter(|c| c.is_object());
    let lead = track.pointer("/artists/items/0").zip(song.artists.first()).map(|(v, artist)| FeedArtist {
        artist: artist.clone(),
        art: v.pointer("/visuals/avatarImage").map(image_set_from_sources).unwrap_or_default(),
        listeners: v.pointer("/stats/monthlyListeners").and_then(Value::as_u64),
    });
    let tags = track.get("discoveryFeedHashtags").and_then(Value::as_array).into_iter().flatten();
    Some(Preview {
        tags: tags.filter_map(|t| Some(FeedTag { title: text(t, "title")?, uri: text(t, "uri").filter(|u| u.starts_with(TAG))? })).collect(),
        audio: clips.into_iter().flatten().find_map(|c| text(c, "url")),
        still: canvas.and_then(|c| c.get("thumbnail")).map(image_set_from_sources).unwrap_or_default(),
        canvas: canvas.filter(|c| text(c, "url").is_some()).map(|c| CanvasInfo {
            uri: text(c, "uri").unwrap_or_default(),
            kind: text(c, "type").unwrap_or_default(),
            file_id: text(c, "fileId"),
            url: text(c, "url"),
        }),
        lead,
        track: song,
    })
}

fn parse(v: &Value) -> (Vec<Preview>, Option<u64>) {
    let feed = v.pointer("/data/getWatchFeedForEntity").unwrap_or(&Value::Null);
    let items = feed.get("items").and_then(Value::as_array);
    let songs = items.into_iter().flatten().filter_map(|i| preview(i.get("data")?)).collect();
    (songs, feed.pointer("/pagingInfo/nextOffset").and_then(Value::as_u64))
}

/// The answer of Spotify as it is, for reports.
pub async fn raw(pf: &Pathfinder, uri: &str, offset: u64) -> Result<Value, SpotifyError> {
    pf.persisted("watchFeedEntity", json!({ "watchFeedUri": uri, "limit": PAGE, "offset": offset })).await
}

/// The same for a genre. `seen` are the songs that came before.
pub async fn raw_tag(pf: &Pathfinder, uri: &str, offset: u64, seen: &[String]) -> Result<Value, SpotifyError> {
    let variables = json!({
        "homeEndUserIntegration": "INTEGRATION_DESKTOP", "sp_t": "", "country": "",
        "discoveryFeedUri": uri, "uri": "spotify:section:0JQ5DABRtFWApcy61XJEvU", "firstItemUri": "",
        "offset": offset, "limit": 40, "previousItems": seen
    });
    pf.persisted("watchFeedView", variables).await
}
fn parse_tag(v: &Value) -> (Vec<Preview>, Option<u64>) {
    let sections = v.pointer("/data/homeSections/sections").and_then(Value::as_array);
    let (mut songs, mut next) = (Vec::new(), None);
    for items in sections.into_iter().flatten().filter_map(|s| s.get("sectionItems")) {
        let all = items.get("items").and_then(Value::as_array).into_iter().flatten();
        songs.extend(all.filter_map(|i| preview(i.pointer("/content/data")?)));
        next = next.or(items.pointer("/pagingInfo/nextOffset").and_then(Value::as_u64))
    }
    (songs, next)
}

/// What Spotify says of these pages apart from their songs, and what the first previews look like.
#[cfg(feature = "lab")]
pub async fn report(pf: &Pathfinder, uris: &[String]) -> Value {
    let mut out = Vec::new();
    for uri in uris {
        let answer = match uri.split(':').nth(1) {
            Some("album") => pf.get_album(uri).await,
            Some("artist") => pf.artist_overview(uri).await,
            _ => pf.web("fetchPlaylist", json!({ "uri": uri, "offset": 0, "limit": 1, "enableWatchFeedEntrypoint": true, "includeEpisodeContentRatingsV2": false })).await,
        };
        let mut page = answer.unwrap_or_else(|e| json!({ "failed": e.to_string() }));
        if let Some(page) = page.pointer_mut("/data").and_then(Value::as_object_mut).and_then(|d| d.values_mut().next()).and_then(Value::as_object_mut) {
            for long in ["content", "tracksV2", "discography", "relatedContent", "goods", "visuals", "moreAlbumsByArtist"] {
                page.remove(long);
            }
        }
        let entry = page.pointer("/data").and_then(Value::as_object).and_then(|d| d.values().next()).and_then(link);
        let feed = match &entry {
            Some(l) => raw(pf, &l.uri, 0).await.unwrap_or_else(|e| json!({ "failed": e.to_string() })),
            None => Value::Null,
        };
        let tag = parse(&feed).0.into_iter().flat_map(|p| p.tags).next();
        let tag = match &tag {
            Some(t) => json!({ "uri": t.uri, "feed": raw_tag(pf, &t.uri, 0, &[]).await.unwrap_or_else(|e| json!({ "failed": e.to_string() })) }),
            None => Value::Null,
        };
        out.push(json!({ "uri": uri, "page": page, "feed": feed, "tag": tag }))
    }
    out.into()
}

/// The previews of the feed `uri` from `offset` on, and where the next ones begin. `seen` are the songs
/// before that.
pub async fn load_feed(pf: &Pathfinder, uri: &str, offset: u64, seen: &[String]) -> Result<(Vec<Preview>, Option<u64>), SpotifyError> {
    let tag = uri.starts_with(TAG);
    let v = if tag { raw_tag(pf, uri, offset, seen).await? } else { raw(pf, uri, offset).await? };
    let (songs, next) = if tag { parse_tag(&v) } else { parse(&v) };
    if songs.is_empty() {
        ensure_no_errors(&v)?
    }
    // The same place again would never end.
    Ok((songs, next.filter(|n| *n > offset)))
}

/// The sound of a preview, an MP3 file that everybody can get.
pub async fn load_preview(api: &ApiClient, url: &str) -> Result<Vec<u8>, SpotifyError> {
    let bytes = api.get_public_bytes(url, &[]).await?;
    if bytes.is_empty() || bytes.len() > MAX_AUDIO {
        return Err(SpotifyError::Status { status: 0, body: format!("a preview of {} bytes", bytes.len()) });
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_say_whether_they_have_previews() {
        let page = |uri: &str| json!({ "watchFeedEntrypoint": { "entrypointUri": uri, "thumbnailImage": { "data": { "__typename": "ImageV2", "imageId": "https://i.scdn.co/image/a" } } } });
        let found = link(&page("spotify:watch-feed:album:1")).unwrap();
        assert_eq!((found.uri.as_str(), found.art.pick(40).as_deref()), ("spotify:watch-feed:album:1", Some("https://i.scdn.co/image/a")));
        // Those of podcasts have no songs in them.
        for uri in ["spotify:watch-feed:show:1", "spotify:album:1", ""] {
            assert!(link(&page(uri)).is_none(), "{uri}")
        }
        assert!(link(&json!({ "watchFeedEntrypoint": null })).is_none() && link(&json!({})).is_none());
    }
    #[test]
    fn previews_keep_what_can_be_played() {
        let artist = json!({ "uri": "spotify:artist:a", "profile": { "name": "A" }, "visuals": { "avatarImage": { "sources": [{ "url": "https://x/a" }] } }, "stats": { "monthlyListeners": 33000 } });
        let song = |uri: &str, extra: Value| {
            let mut v = json!({ "uri": uri, "name": "S", "artists": { "items": [artist] }, "albumOfTrack": { "uri": "spotify:album:b", "name": "B" }, "contentRating": { "label": "EXPLICIT" } });
            v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            json!({ "__typename": "TrackResponseWrapper", "data": v })
        };
        let full = json!({
            "previews": { "audioPreviews": { "items": [{ "url": null }, { "url": "https://p.scdn.co/mp3-preview/1" }] } },
            "canvas": { "uri": "c", "type": "VIDEO_LOOPING", "fileId": "f", "url": "https://canvaz.scdn.co/1.mp4", "thumbnail": { "sources": [{ "url": "https://x/t" }] } }
        });
        let answer = json!({ "data": { "getWatchFeedForEntity": { "items": [
            song("spotify:track:1", full),
            song("spotify:track:2", json!({ "previews": null, "canvas": null, "discoveryFeedHashtags": [
                { "title": "shoegaze", "uri": "spotify:watch-feed:discovery-feed:1" }, { "title": "", "uri": "spotify:watch-feed:discovery-feed:2" }, { "title": "x", "uri": "spotify:album:3" }
            ] })),
            { "__typename": "NotFound" }, song("spotify:episode:3", json!({}))
        ], "pagingInfo": { "nextOffset": 25 } } } });
        let (songs, next) = parse(&answer);
        assert_eq!((songs.len(), next), (2, Some(25)));
        let lead = songs[0].lead.as_ref().unwrap();
        assert_eq!((lead.artist.name.as_str(), lead.listeners), ("A", Some(33000)));
        assert_eq!(songs[0].audio.as_deref(), Some("https://p.scdn.co/mp3-preview/1"));
        assert!(songs[0].canvas.is_some() && songs[0].track.explicit && !songs[0].still.sources.is_empty());
        assert!(songs[1].canvas.is_none() && songs[1].audio.is_none());
        assert!(parse(&json!({ "errors": [] })).0.is_empty());
        let tag = FeedTag { title: "shoegaze".into(), uri: "spotify:watch-feed:discovery-feed:1".into() };
        assert!(songs[0].tags.is_empty() && songs[1].tags == [tag]);
        // Those of a genre come as sections.
        let items = answer.pointer("/data/getWatchFeedForEntity/items").unwrap().as_array().unwrap();
        let items: Vec<Value> = items.iter().map(|i| json!({ "content": i })).collect();
        let (songs, next) = parse_tag(&json!({ "data": { "homeSections": { "sections": [{ "sectionItems": { "items": items, "pagingInfo": { "nextOffset": 40 } } }] } } }));
        assert_eq!((songs.len(), next), (2, Some(40)));
    }
}
