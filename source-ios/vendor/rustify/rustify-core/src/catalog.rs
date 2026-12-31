//! Data models and JSON parsers for Spotify GraphQL / spclient responses.

use crate::proto::{first_bytes, first_varint, parse_fields, Field};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ImageSource {
    pub url: String,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ImageSet {
    pub sources: Vec<ImageSource>,
}

impl ImageSet {
    /// Picks the smallest source that is at least `target` wide, otherwise the largest.
    pub fn pick(&self, target: u32) -> Option<String> {
        if self.sources.is_empty() {
            return None;
        }
        let w = |s: &ImageSource| s.width.or(s.height).unwrap_or(0);
        let mut best: Option<&ImageSource> = None;
        for s in &self.sources {
            if w(s) >= target && best.map_or(true, |b| w(s) < w(b)) {
                best = Some(s);
            }
        }
        best.or_else(|| self.sources.iter().max_by_key(|s| w(s)))
            .map(|s| s.url.clone())
    }

    /// The largest file Spotify has of this picture, which responses do not list. Only for
    /// addresses whose sizes are known. The file can still be missing.
    pub fn best_url(&self) -> Option<String> {
        let url = self.pick(u32::MAX)?;
        let (host, id) = url.strip_prefix("https://")?.split_once("/image/")?;
        let known = ["i.scdn.co", "image-cdn-ak.spotifycdn.com", "image-cdn-fa.spotifycdn.com"].contains(&host);
        if !known || id.len() != 40 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        // 16 digits for kind and size, then 24 that name the picture.
        let size = match &id[..12] {
            "ab67616d0000" => "82c1", // album, up to 2000
            "ab6761610000" => "e5eb", // artist, 640
            "ab67706c0000" => "bebb", // playlist of a listener, 640
            "ab67706f0000" => "0004", // playlist by Spotify, 1280
            _ => return None,
        };
        Some(format!("https://{host}/image/{}{size}{}", &id[..12], &id[16..]))
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ArtistRef {
    pub uri: String,
    pub name: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct AlbumRef {
    pub uri: String,
    pub name: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Track {
    pub uri: String,
    pub title: String,
    pub artists: Vec<ArtistRef>,
    pub artist_names: String,
    pub album: Option<AlbumRef>,
    pub duration_ms: u64,
    pub art: ImageSet,
    pub color: Option<u32>,
    pub playable: bool,
    pub explicit: bool,
    pub track_number: u32,
    pub disc_number: u32,
    pub playcount: Option<u64>,
    /// ISO timestamp when the track was added to the containing playlist or
    /// collection (empty when the loader has no such metadata).
    #[serde(default)]
    pub added_at: String,
    #[serde(skip)]
    pub narration: Option<crate::dj::Clip>,
}

impl Track {
    /// Whether it is worth a try. What Spotify says is about this very edition, and often there is
    /// another one that plays in its place. Songs that are gone have no length.
    pub fn is_playable(&self) -> bool {
        self.playable || self.duration_ms > 0 && self.uri.starts_with("spotify:track:")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum EntityKind {
    Album,
    Playlist,
    Artist,
    Track,
    Other,
}

impl Default for EntityKind {
    fn default() -> Self {
        Self::Other
    }
}

#[derive(Clone, Debug)]
pub struct Card {
    pub uri: String,
    pub kind: EntityKind,
    pub title: String,
    pub subtitle: String,
    pub art: ImageSet,
    pub color: Option<u32>,
    pub round: bool,
    pub track: Option<Track>,
}

#[derive(Clone, Debug)]
pub struct HomeChip {
    pub id: String,
    pub label: String,
}

#[derive(Clone, Debug, Default)]
pub struct HomeSection {
    pub title: String,
    pub subtitle: String,
    pub cards: Vec<Card>,
    /// What was played last, whatever that is called in the language of the account.
    pub recent: bool,
    /// Where all of it is: a section, or the page of a genre. Empty where Spotify has no such place.
    pub uri: String,
    /// How many cards it has there, or 0 where nobody says.
    pub total: usize,
    /// Some of it was asked for and did not come.
    pub cut: bool,
}

/// The page of a genre, a mood or a topic of podcasts, and also one whole section of such a page, or the
/// books of an author.
#[derive(Clone, Debug, Default)]
pub struct GenrePage {
    pub title: String,
    pub subtitle: String,
    /// What an author says about themselves.
    pub about: String,
    pub color: Option<u32>,
    pub sections: Vec<GenreSection>,
    /// Some of it was asked for and did not come.
    pub cut: bool,
}
impl GenrePage {
    /// The page tells its shelves apart by their names. One without a name gets that of the page, and
    /// those with the same become one.
    fn name_shelves(&mut self) {
        let mut out: Vec<GenreSection> = Vec::with_capacity(self.sections.len());
        for mut s in std::mem::take(&mut self.sections) {
            let mut seen = std::collections::HashSet::new();
            s.tiles.retain(|t| seen.insert(t.uri.clone()));
            if s.whole || s.related || !s.tiles.is_empty() {
                out.push(s);
                continue;
            }
            if s.shelf.title.is_empty() {
                s.shelf.title = self.title.clone()
            }
            match out.iter_mut().find(|o| !o.whole && !o.related && o.tiles.is_empty() && o.shelf.title == s.shelf.title) {
                Some(same) => {
                    same.shelf.cards.extend(s.shelf.cards);
                    // Neither of the two addresses has all of them.
                    same.shelf.uri.clear();
                    same.shelf.total = same.shelf.cards.len()
                }
                None => out.push(s),
            }
        }
        self.sections = out
    }
}

#[derive(Clone, Debug, Default)]
pub struct GenreSection {
    pub shelf: HomeSection,
    /// The genres among what is in it, which have tiles of their own.
    pub tiles: Vec<BrowseCard>,
    /// It is shown as a grid. Then `shelf.uri` is where the rest of it is, if it is not all there.
    pub whole: bool,
    /// Its genres are related ones, which are only named.
    pub related: bool,
}

/// The shelves of an artist that have a page of their own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ArtistShelf {
    AppearsOn,
    Related,
    Featuring,
}

#[derive(Clone, Debug, Default)]
pub struct HomeData {
    pub greeting: String,
    pub chips: Vec<HomeChip>,
    pub sections: Vec<HomeSection>,
}

#[derive(Clone, Debug)]
pub struct BrowseCard {
    pub uri: String,
    pub title: String,
    pub color: u32,
    pub art: ImageSet,
}

#[derive(Clone, Debug)]
pub enum TopResult {
    Card(Card),
    Track(Track),
}

/// A kind of search result that loads page by page.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SearchGroup {
    Tracks,
    Albums,
    Artists,
    Playlists,
    Profiles,
    Podcasts,
    Audiobooks,
    Episodes,
    Authors,
}

impl SearchGroup {
    pub const ALL: [Self; 9] = [
        Self::Tracks,
        Self::Albums,
        Self::Artists,
        Self::Playlists,
        Self::Profiles,
        Self::Podcasts,
        Self::Audiobooks,
        Self::Episodes,
        Self::Authors,
    ];
    /// Results asked for per page.
    pub const PAGE: u64 = 50;
    /// Spotify serves no results past this offset.
    const END: u64 = 1000;

    fn operation(self) -> &'static str {
        match self {
            Self::Tracks => "searchTracks",
            Self::Albums => "searchAlbums",
            Self::Artists => "searchArtists",
            Self::Playlists => "searchPlaylists",
            Self::Profiles => "searchUsers",
            Self::Podcasts => "searchPodcasts",
            Self::Audiobooks => "searchAudiobooks",
            Self::Episodes => "searchFullEpisodes",
            Self::Authors => "searchAuthors",
        }
    }
    /// Name of the group in the `searchV2` object of a response.
    fn field(self) -> &'static str {
        match self {
            Self::Tracks => "tracksV2",
            Self::Albums => "albumsV2",
            Self::Artists => "artists",
            Self::Playlists => "playlists",
            Self::Profiles => "users",
            Self::Podcasts => "podcasts",
            Self::Audiobooks => "audiobooks",
            Self::Episodes => "episodes",
            Self::Authors => "authors",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct SearchData {
    pub query: String,
    pub top: Option<TopResult>,
    pub tracks: Vec<Track>,
    pub albums: Vec<Card>,
    pub artists: Vec<Card>,
    pub playlists: Vec<Card>,
    pub profiles: Vec<Card>,
    pub podcasts: Vec<Card>,
    pub audiobooks: Vec<Card>,
    pub episodes: Vec<Card>,
    pub authors: Vec<Card>,
    /// Offset of the next page of each group that has more results.
    pub next: HashMap<SearchGroup, u64>,
}

impl SearchData {
    fn cards_mut(&mut self, group: SearchGroup) -> Option<&mut Vec<Card>> {
        Some(match group {
            SearchGroup::Tracks => return None,
            SearchGroup::Albums => &mut self.albums,
            SearchGroup::Artists => &mut self.artists,
            SearchGroup::Playlists => &mut self.playlists,
            SearchGroup::Profiles => &mut self.profiles,
            SearchGroup::Podcasts => &mut self.podcasts,
            SearchGroup::Audiobooks => &mut self.audiobooks,
            SearchGroup::Episodes => &mut self.episodes,
            SearchGroup::Authors => &mut self.authors,
        })
    }

    /// Appends a page of `group`, without the results that are already here:
    /// the ranking can shift between two requests.
    pub fn extend(&mut self, group: SearchGroup, mut page: SearchData) {
        match page.next.get(&group) {
            Some(&offset) => self.next.insert(group, offset),
            None => self.next.remove(&group),
        };
        if group == SearchGroup::Tracks {
            let mut seen: HashSet<String> = self.tracks.iter().map(|t| t.uri.clone()).collect();
            page.tracks.retain(|t| seen.insert(t.uri.clone()));
            self.tracks.append(&mut page.tracks);
        } else if let (Some(cards), Some(more)) = (self.cards_mut(group), page.cards_mut(group)) {
            let mut seen: HashSet<String> = cards.iter().map(|c| c.uri.clone()).collect();
            more.retain(|c| seen.insert(c.uri.clone()));
            cards.append(more);
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct PlaylistSummary {
    pub uri: String,
    pub title: String,
    pub description: String,
    pub owner: String,
    pub art: ImageSet,
    pub length: u64,
}

/// A member of a collaborative playlist, or the person who added a song.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaylistMember {
    pub name: String,
    pub username: String,
}

#[derive(Clone, Debug, Default)]
pub struct PlaylistPage {
    pub uri: String,
    pub title: String,
    pub description: String,
    /// Name to show. Links to the profile use `owner_id`.
    pub owner: String,
    pub owner_id: String,
    pub art: ImageSet,
    pub color: Option<u32>,
    pub tracks: Vec<Track>,
    /// Playlist item row ids (GraphQL `uid`), aligned with `tracks`. Used by
    /// remove/move playlist item mutations. May be empty for fallback loads.
    pub uids: Vec<String>,
    /// People who can add songs to the playlist, the owner first.
    pub members: Vec<PlaylistMember>,
    /// Who added each row, aligned with `tracks`; empty names where unknown.
    pub added_by: Vec<PlaylistMember>,
    pub total_tracks: u64,
    pub total_ms: u64,
    /// Short previews of the songs, where Spotify has them.
    pub feed: Option<crate::feed::FeedLink>,
    /// The listener that Spotify made it for, by name. Empty for all others.
    pub made_for: String,
    /// Whether everybody can see it, when that is known.
    pub public: Option<bool>,
}

#[derive(Clone, Debug, Default)]
pub struct AlbumPage {
    pub uri: String,
    pub title: String,
    pub artists: Vec<ArtistRef>,
    pub artist_names: String,
    pub art: ImageSet,
    pub color: Option<u32>,
    pub tracks: Vec<Track>,
    pub total_ms: u64,
    pub year: String,
    pub album_type: String,
    pub label: String,
    pub copyright: String,
    /// Short previews of the songs, where Spotify has them.
    pub feed: Option<crate::feed::FeedLink>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ArtistLink {
    pub name: String,
    pub url: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ArtistCity {
    pub city: String,
    pub country: String,
    pub listeners: u64,
}

/// What is known of a record besides its card.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReleaseFacts {
    /// `Album`, `Single`, `EP` or `Compilation`.
    pub kind: String,
    pub year: Option<u32>,
    /// The day it came out, in ISO 8601. Empty when only the year is known.
    pub date: String,
    pub songs: Option<u64>,
}

#[derive(Clone, Debug, Default)]
pub struct ArtistPage {
    pub uri: String,
    pub name: String,
    pub bio: String,
    /// Original biography markup with clickable `<a href="spotify:...">` links.
    pub bio_html: String,
    pub bio_type: String,
    pub monthly_listeners: u64,
    pub followers: u64,
    pub art: ImageSet,
    pub header_art: ImageSet,
    pub color: Option<u32>,
    pub top_tracks: Vec<Track>,
    pub albums: Vec<Card>,
    pub singles: Vec<Card>,
    pub compilations: Vec<Card>,
    /// Those of all kinds that are played the most, in the order Spotify has.
    pub popular: Vec<Card>,
    pub verified: bool,
    pub is_registered: bool,
    pub external_links: Vec<ArtistLink>,
    pub top_cities: Vec<ArtistCity>,
    pub gallery: Vec<ImageSet>,
    pub release_count: u64,
    pub early_year: Option<u32>,
    pub editorial_playlists: Vec<String>,
    /// Some of the records were asked for and did not come.
    pub cut: bool,
    /// Playlists of Spotify with the artist: "This Is", the radio and others, with what they say of themselves.
    pub featuring: Vec<Card>,
    /// Artists that the listeners of this one play as well.
    pub related: Vec<Card>,
    /// Records of others with this artist on them. Their subtitle is who made them.
    pub appears_on: Vec<Card>,
    /// The record that came out last.
    pub latest: Option<Card>,
    /// Facts of all records on this page, by URI.
    pub releases: HashMap<String, ReleaseFacts>,
    /// Short previews of the songs, where Spotify has them.
    pub feed: Option<crate::feed::FeedLink>,
}

#[derive(Clone, Debug, Default)]
pub struct CreditPerson {
    pub name: String,
    pub role: String,
    pub uri: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct CreditGroup {
    pub name: String,
    pub people: Vec<CreditPerson>,
}

#[derive(Clone, Debug, Default)]
pub struct TrackCredits {
    pub groups: Vec<CreditGroup>,
    pub sources: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct UserProfileView {
    pub uri: String,
    pub username: String,
    pub display_name: String,
    pub image: ImageSet,
    pub color: Option<u32>,
    pub followers: u64,
    pub following: u64,
    pub is_following: bool,
    pub is_verified: bool,
    pub is_current_user: bool,
    pub allow_follows: bool,
    pub show_follows: bool,
    pub pronouns: String,
    pub location: String,
    pub bio: String,
    pub public_playlists: Vec<Card>,
    pub total_public_playlists: u64,
    pub followers_list: Vec<Card>,
    pub following_list: Vec<Card>,
    pub recent_artists: Vec<Card>,
    /// Top artists of the last month; fetched for the listener's own profile.
    pub top_artists: Vec<Card>,
    pub edit_profile_disabled: bool,
    pub edit_name_disabled: bool,
    pub edit_image_disabled: bool,
}

#[derive(Clone, Debug)]
pub enum Load<T> {
    Idle,
    Loading,
    Ready(T),
    Error(String),
}

impl<T> Load<T> {
    pub fn is_loading(&self) -> bool {
        matches!(self, Load::Loading)
    }
    pub fn ready(&self) -> Option<&T> {
        match self {
            Load::Ready(v) => Some(v),
            _ => None,
        }
    }
    pub fn error(&self) -> Option<&str> {
        match self {
            Load::Error(e) => Some(e),
            _ => None,
        }
    }
}

impl<T> Default for Load<T> {
    fn default() -> Self {
        Load::Idle
    }
}

// ---------------------------------------------------------------------------
// parsing helpers

pub fn parse_hex_color(s: &str) -> Option<u32> {
    let s = s.trim().trim_start_matches('#');
    if s.len() >= 6 {
        u32::from_str_radix(&s[..6], 16).ok()
    } else if s.len() == 3 {
        let mut out = String::new();
        for ch in s.chars() {
            out.push(ch);
            out.push(ch);
        }
        u32::from_str_radix(&out, 16).ok()
    } else {
        None
    }
}

/// Finds a representative color under `extractedColors` / `extractedColorSet`.
pub fn deep_color(v: &Value) -> Option<u32> {
    fn walk(v: &Value, extracted: bool) -> Option<u32> {
        match v {
            Value::Object(map) => {
                let extracted = extracted
                    || map.contains_key("extractedColors")
                    || map.contains_key("extractedColorSet");
                if map.contains_key("colorRaw") || map.contains_key("colorDark") {
                    for k in ["colorRaw", "colorDark", "colorLight"] {
                        if let Some(hex) = map
                            .get(k)
                            .and_then(|c| c.get("hex"))
                            .and_then(|h| h.as_str())
                            .and_then(parse_hex_color)
                        {
                            return Some(hex);
                        }
                    }
                }
                if extracted {
                    if let Some(hex) = map
                        .get("hex")
                        .and_then(|h| h.as_str())
                        .and_then(parse_hex_color)
                    {
                        return Some(hex);
                    }
                    for k in ["backgroundBase", "backgroundTintedBase"] {
                        if let Some(base) = map.get(k) {
                            let r = base.get("red").and_then(|x| x.as_u64());
                            let g = base.get("green").and_then(|x| x.as_u64());
                            let b = base.get("blue").and_then(|x| x.as_u64());
                            if let (Some(r), Some(g), Some(b)) = (r, g, b) {
                                return Some(((r as u32 & 0xff) << 16) | ((g as u32 & 0xff) << 8) | (b as u32 & 0xff));
                            }
                        }
                    }
                }
                for (k, val) in map {
                    if matches!(k.as_str(), "colorRaw" | "colorDark" | "colorLight") {
                        if let Some(hex) = val
                            .get("hex")
                            .and_then(|h| h.as_str())
                            .and_then(parse_hex_color)
                        {
                            return Some(hex);
                        }
                    }
                }
                for val in map.values() {
                    if let Some(c) = walk(val, extracted) {
                        return Some(c);
                    }
                }
                None
            }
            Value::Array(arr) => arr.iter().find_map(|x| walk(x, extracted)),
            _ => None,
        }
    }
    walk(v, false)
}

pub fn image_set_from_sources(v: &Value) -> ImageSet {
    let arr = if v.is_array() {
        v.as_array()
    } else {
        v.get("sources").and_then(|s| s.as_array())
    };
    let mut sources = Vec::new();
    if let Some(arr) = arr {
        for item in arr {
            if let Some(url) = item.get("url").and_then(|u| u.as_str()) {
                if url.is_empty() {
                    continue;
                }
                let width = item
                    .get("width")
                    .or_else(|| item.get("maxWidth"))
                    .and_then(|x| x.as_u64())
                    .map(|x| x as u32);
                let height = item
                    .get("height")
                    .or_else(|| item.get("maxHeight"))
                    .and_then(|x| x.as_u64())
                    .map(|x| x as u32);
                sources.push(ImageSource {
                    url: url.to_string(),
                    width,
                    height,
                });
            }
        }
    }
    ImageSet { sources }
}

pub fn image_set_from_images(v: &Value) -> ImageSet {
    let first = v.get("items").and_then(|i| i.as_array()).and_then(|a| a.first());
    if let Some(first) = first {
        image_set_from_sources(first)
    } else {
        ImageSet::default()
    }
}

pub fn image_set_from_picture_size(v: &Value) -> ImageSet {
    let mut sources = Vec::new();
    if let Some(arr) = v.as_array() {
        for item in arr {
            if let Some(url) = item.get("url").and_then(|u| u.as_str()) {
                let target = item.get("targetName").and_then(|t| t.as_str()).unwrap_or("");
                let width = match target {
                    "small" => Some(160),
                    "default" => Some(300),
                    "large" | "xlarge" => Some(640),
                    _ => None,
                };
                sources.push(ImageSource {
                    url: url.to_string(),
                    width,
                    height: width,
                });
            }
        }
    }
    ImageSet { sources }
}

fn parse_artists_from_array(arr: &[Value]) -> Vec<ArtistRef> {
    let mut out = Vec::new();
    for item in arr {
        let name = item
            .pointer("/profile/name")
            .or_else(|| item.get("name"))
            .and_then(|n| n.as_str())
            .unwrap_or("")
            .to_string();
        let uri = item.get("uri").and_then(|u| u.as_str()).unwrap_or("").to_string();
        if !name.is_empty() {
            out.push(ArtistRef { uri, name });
        }
    }
    out
}

pub fn parse_artists(v: &Value) -> Vec<ArtistRef> {
    if let Some(arr) = v
        .pointer("/artists/items")
        .and_then(|i| i.as_array())
    {
        let out = parse_artists_from_array(arr);
        if !out.is_empty() {
            return out;
        }
    }
    let mut out = Vec::new();
    for key in ["firstArtist", "otherArtists"] {
        if let Some(arr) = v.pointer(&format!("/{key}/items")).and_then(|i| i.as_array()) {
            out.extend(parse_artists_from_array(arr));
        }
    }
    out
}

fn is_video_track(v: &Value) -> bool {
    matches!(
        v.get("trackMediaType")
            .or_else(|| v.get("mediaType"))
            .and_then(Value::as_str),
        Some("VIDEO")
    )
}

pub fn parse_track(v: &Value, fallback_uri: &str) -> Track {
    let t = v;
    let title = t
        .get("name")
        .and_then(|n| n.as_str())
        .unwrap_or("Unknown track")
        .to_string();
    let artists = parse_artists(t);
    let artist_names = if artists.is_empty() {
        "Unknown artist".to_string()
    } else {
        artists
            .iter()
            .map(|a| a.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let album_val = t.get("albumOfTrack");
    let album = album_val.and_then(|a| {
        let name = a.get("name").and_then(|n| n.as_str());
        let uri = a.get("uri").and_then(|u| u.as_str());
        match (name, uri) {
            (Some(name), Some(uri)) => Some(AlbumRef {
                uri: uri.to_string(),
                name: name.to_string(),
            }),
            _ => None,
        }
    });
    let art = album_val
        .map(|a| image_set_from_sources(a.get("coverArt").unwrap_or(&Value::Null)))
        .filter(|a| !a.sources.is_empty())
        .or_else(|| {
            t.get("coverArt")
                .map(|c| image_set_from_sources(c))
                .filter(|a| !a.sources.is_empty())
        })
        .unwrap_or_default();
    let color = album_val
        .and_then(deep_color)
        .or_else(|| deep_color(t));
    let duration_ms = t
        .pointer("/duration/totalMilliseconds")
        .or_else(|| t.pointer("/trackDuration/totalMilliseconds"))
        .and_then(|n| n.as_u64())
        .unwrap_or(0);
    let playable = t
        .pointer("/playability/playable")
        .and_then(|p| p.as_bool())
        .unwrap_or(true);
    let explicit = t
        .pointer("/contentRating/label")
        .and_then(|l| l.as_str())
        .map(|l| l.eq_ignore_ascii_case("EXPLICIT"))
        .unwrap_or(false);
    let track_number = t.get("trackNumber").and_then(|n| n.as_u64()).unwrap_or(0) as u32;
    let disc_number = t.get("discNumber").and_then(|n| n.as_u64()).unwrap_or(0) as u32;
    let playcount = t
        .get("playcount")
        .and_then(|p| p.as_str().and_then(|s| s.parse::<u64>().ok()).or_else(|| p.as_u64()));
    let uri = t
        .get("uri")
        .or_else(|| t.get("_uri"))
        .and_then(|u| u.as_str())
        .unwrap_or(fallback_uri)
        .to_string();
    Track {
        uri,
        title,
        artists,
        artist_names,
        album,
        duration_ms,
        art,
        color,
        playable,
        explicit,
        track_number,
        disc_number,
        playcount,
        added_at: String::new(),
        narration: None,
    }
}

pub fn parse_album_release_card(rel: &Value, artist: Option<&ArtistRef>) -> Option<Card> {
    let uri = rel.get("uri").and_then(|u| u.as_str())?.to_string();
    let title = rel
        .get("name")
        .and_then(|n| n.as_str())
        .unwrap_or("Album")
        .to_string();
    let year = rel
        .pointer("/date/year")
        .and_then(|y| y.as_u64())
        .map(|y| y.to_string())
        .or_else(|| {
            rel.pointer("/date/isoString")
                .and_then(|s| s.as_str())
                .and_then(|s| s.get(..4))
                .map(|s| s.to_string())
        })
        .unwrap_or_default();
    let kind = rel
        .get("type")
        .and_then(|t| t.as_str())
        .unwrap_or("ALBUM");
    let subtitle = match (year.is_empty(), artist) {
        (false, Some(a)) => format!("{year} · {}", a.name),
        (false, None) => format!("{year} · {}", title_case_kind(kind)),
        (true, Some(a)) => a.name.clone(),
        (true, None) => title_case_kind(kind),
    };
    let art = image_set_from_sources(rel.get("coverArt").unwrap_or(&Value::Null));
    let color = deep_color(rel.get("coverArt").unwrap_or(&Value::Null));
    Some(Card {
        uri,
        kind: EntityKind::Album,
        title,
        subtitle,
        art,
        color,
        round: false,
        track: None,
    })
}

/// New releases of the artists the account follows, each with its artists below the title, and the day
/// it came out.
pub async fn load_whats_new(pf: &Pathfinder) -> Result<Vec<(Card, String)>, SpotifyError> {
    let v = pf.whats_new().await?;
    if v.pointer("/data/whatsNewFeedItems/items").is_none() {
        crate::pathfinder::ensure_no_errors(&v)?;
    }
    Ok(parse_whats_new(&v))
}
fn parse_whats_new(v: &Value) -> Vec<(Card, String)> {
    let items = v.pointer("/data/whatsNewFeedItems/items").and_then(Value::as_array);
    let mut seen = std::collections::HashSet::new();
    let mut all: Vec<(Card, String)> = items
        .into_iter()
        .flatten()
        .filter_map(|i| i.pointer("/content/data"))
        .filter(|d| d.get("__typename").and_then(Value::as_str) == Some("Album"))
        .filter_map(|d| {
            let names: Vec<&str> = d.pointer("/artists/items").and_then(Value::as_array)?.iter().filter_map(|a| a.pointer("/profile/name")?.as_str()).collect();
            let card = Card { subtitle: names.join(", "), ..parse_album_release_card(d, None)? };
            let day = d.pointer("/date/isoString").and_then(Value::as_str).unwrap_or("").to_owned();
            seen.insert(card.uri.clone()).then_some((card, day))
        })
        .collect();
    all.sort_by(|a, b| b.1.cmp(&a.1));
    all
}

fn release_facts(rel: &Value) -> ReleaseFacts {
    let number = |at: &str| rel.pointer(at).and_then(Value::as_u64);
    let iso = rel.pointer("/date/isoString").and_then(Value::as_str).unwrap_or("");
    let precision = rel.pointer("/date/precision").and_then(Value::as_str);
    let year = number("/date/year").and_then(|y| u32::try_from(y).ok()).or_else(|| iso.get(..4)?.parse().ok());
    let date = match (year, number("/date/month"), number("/date/day")) {
        _ if precision.is_some_and(|p| p != "DAY") => String::new(),
        (Some(y), Some(m @ 1..=12), Some(d @ 1..=31)) => format!("{y:04}-{m:02}-{d:02}"),
        _ => iso.get(..10).unwrap_or("").to_string(),
    };
    ReleaseFacts {
        kind: title_case_kind(rel.get("type").and_then(Value::as_str).unwrap_or("ALBUM")),
        year,
        date,
        songs: number("/tracks/totalCount"),
    }
}

/// The records in a part of the page of an artist. Some parts keep editions of one record together.
fn release_values(items: Option<&Value>) -> Vec<&Value> {
    let items = items.and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
    items
        .iter()
        .flat_map(|it| match it.pointer("/releases/items").and_then(Value::as_array) {
            Some(editions) => editions.as_slice(),
            None => std::slice::from_ref(it),
        })
        .collect()
}

fn title_case_kind(kind: &str) -> String {
    match kind {
        "SINGLE" => "Single".into(),
        "EP" => "EP".into(),
        "COMPILATION" => "Compilation".into(),
        _ => "Album".into(),
    }
}

/// Parses an entity wrapper such as `AlbumResponseWrapper` / `Playlist` etc.
pub fn parse_card(wrapper: &Value) -> Option<Card> {
    let w = wrapper.get("item").unwrap_or(wrapper);
    let data = w.get("data").filter(|d| d.get("__typename").is_some());
    let entity = data.unwrap_or(w);
    let typename = entity.get("__typename").and_then(|t| t.as_str()).unwrap_or("");
    match typename {
        "Podcast" | "Audiobook" | "Episode" | "Chapter" | "Show" => {
            let uri = entity.get("uri").or_else(|| w.get("uri"))?.as_str()?;
            let art = entity.get("coverArt").unwrap_or(&Value::Null);
            let mut images = image_set_from_sources(art);
            if images.sources.is_empty() {
                images = image_set_any(entity.get("visualIdentity").unwrap_or(&Value::Null));
            }
            let subtitle = entity
                .pointer("/publisher/name")
                .and_then(Value::as_str)
                .or_else(|| entity.pointer("/authorsV2/0/name").and_then(Value::as_str))
                .or_else(|| entity.pointer("/podcastV2/data/name").and_then(Value::as_str))
                .or_else(|| entity.pointer("/audiobookV2/data/name").and_then(Value::as_str))
                .unwrap_or(typename);
            let title = entity
                .get("name")
                .and_then(Value::as_str)
                .or_else(|| entity.pointer("/podcastV2/data/name").and_then(Value::as_str))
                .or_else(|| entity.pointer("/audiobookV2/data/name").and_then(Value::as_str))?;
            Some(Card {
                uri: uri.into(),
                kind: EntityKind::Other,
                title: title.into(),
                subtitle: subtitle.into(),
                art: images,
                color: deep_color(art).or_else(|| deep_color(entity)),
                round: false,
                track: None,
            })
        }
        "User" => {
            let uri = entity.get("uri").and_then(Value::as_str)?;
            if uri.is_empty() {
                return None;
            }
            let username = entity.get("username").and_then(Value::as_str).unwrap_or("");
            let title = entity
                .get("displayName")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .or_else(|| entity.get("name").and_then(Value::as_str))
                .filter(|s| !s.is_empty())
                .unwrap_or(username);
            if title.is_empty() {
                return None;
            }
            let avatar = entity.get("avatar").unwrap_or(&Value::Null);
            let mut art = image_set_from_sources(avatar);
            if art.sources.is_empty() {
                art = image_set_any(entity.get("visualIdentity").unwrap_or(&Value::Null));
            }
            let subtitle = if username.is_empty() {
                "Profile".into()
            } else {
                format!("Profile · {username}")
            };
            Some(Card {
                uri: uri.into(),
                kind: EntityKind::Other,
                title: title.into(),
                subtitle,
                art,
                color: deep_color(avatar),
                round: true,
                track: None,
            })
        }
        "AuthorV2" | "Author" => {
            let uri = entity.get("uri").and_then(Value::as_str)?;
            if uri.is_empty() {
                return None;
            }
            let title = entity
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())?;
            let visual = entity.get("visualIdentity").unwrap_or(&Value::Null);
            Some(Card {
                uri: uri.into(),
                kind: EntityKind::Other,
                title: title.into(),
                subtitle: "Author".into(),
                art: image_set_any(visual),
                color: deep_color(visual).or_else(|| deep_color(entity)),
                round: true,
                track: None,
            })
        }
        "Genre" => {
            let uri = entity.get("uri").and_then(Value::as_str)?;
            if uri.is_empty() {
                return None;
            }
            let image = entity.get("image").unwrap_or(&Value::Null);
            Some(Card {
                uri: uri.into(),
                kind: EntityKind::Other,
                title: entity.get("name").and_then(Value::as_str)?.into(),
                subtitle: "Genre".into(),
                art: image_set_from_sources(image),
                color: deep_color(image),
                round: false,
                track: None,
            })
        }
        "Album" => {
            let uri = entity
                .get("uri")
                .and_then(|u| u.as_str())
                .or_else(|| w.get("uri").and_then(|u| u.as_str()))
                .unwrap_or("")
                .to_string();
            if uri.is_empty() {
                return None;
            }
            let title = entity
                .get("name")
                .and_then(|n| n.as_str())
                .unwrap_or("Album")
                .to_string();
            let artists = parse_artists(entity);
            let subtitle = if artists.is_empty() {
                "Album".to_string()
            } else {
                artists
                    .iter()
                    .map(|a| a.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            let art = image_set_from_sources(entity.get("coverArt").unwrap_or(&Value::Null));
            let color = deep_color(entity.get("coverArt").unwrap_or(&Value::Null))
                .or_else(|| deep_color(entity));
            Some(Card {
                uri,
                kind: EntityKind::Album,
                title,
                subtitle,
                art,
                color,
                round: false,
                track: None,
            })
        }
        "Playlist" => {
            let uri = entity
                .get("uri")
                .and_then(|u| u.as_str())
                .or_else(|| w.get("uri").and_then(|u| u.as_str()))
                .unwrap_or("")
                .to_string();
            let attrs = entity.get("attributes").and_then(|a| a.as_array());
            let attr = |key: &str| -> Option<String> {
                attrs.and_then(|arr| {
                    arr.iter()
                        .find(|a| a.get("key").and_then(|k| k.as_str()) == Some(key))
                        .and_then(|a| a.get("value").and_then(|v| v.as_str()))
                        .map(|s| s.to_string())
                })
            };
            let title = entity
                .get("name")
                .and_then(|n| n.as_str())
                .map(|s| s.to_string())
                .or_else(|| attr("name"))
                .unwrap_or_else(|| "Playlist".to_string());
            let owner = entity
                .pointer("/ownerV2/data/name")
                .and_then(|n| n.as_str())
                .map(|s| s.to_string())
                .unwrap_or_else(|| "Spotify".to_string());
            let mut art = entity
                .get("images")
                .map(image_set_from_images)
                .unwrap_or_default();
            if art.sources.is_empty() {
                if let Some(url) = attr("image_url") {
                    art.sources.push(ImageSource {
                        url,
                        width: Some(640),
                        height: Some(640),
                    });
                }
            }
            let color = entity
                .get("images")
                .and_then(|i| i.pointer("/items/0"))
                .and_then(deep_color)
                .or_else(|| attr("primary_color").as_deref().and_then(parse_hex_color));
            Some(Card {
                uri,
                kind: EntityKind::Playlist,
                title,
                subtitle: owner,
                art,
                color,
                round: false,
                track: None,
            })
        }
        "Artist" => {
            let uri = entity
                .get("uri")
                .and_then(|u| u.as_str())
                .unwrap_or("")
                .to_string();
            if uri.is_empty() {
                return None;
            }
            let title = entity
                .pointer("/profile/name")
                .and_then(|n| n.as_str())
                .unwrap_or("Artist")
                .to_string();
            let mut art = entity
                .get("visuals")
                .map(|v| image_set_from_sources(v.get("avatarImage").unwrap_or(&Value::Null)))
                .unwrap_or_default();
            if art.sources.is_empty() {
                art = image_set_from_sources(
                    entity
                        .pointer("/visualIdentity/squareCoverImage")
                        .unwrap_or(&Value::Null),
                );
            }
            if art.sources.is_empty() {
                art = image_set_from_sources(
                    entity
                        .pointer("/visualIdentity/wideFullBleedImage")
                        .unwrap_or(&Value::Null),
                );
            }
            let color = deep_color(entity);
            Some(Card {
                uri,
                kind: EntityKind::Artist,
                title,
                subtitle: "Artist".into(),
                art,
                color,
                round: true,
                track: None,
            })
        }
        "UnknownType" => {
            let uri = w.get("uri").and_then(|u| u.as_str()).unwrap_or("");
            if uri == "spotify:user:@:collection" || uri == COLLECTION_TRACKS_URI {
                Some(Card {
                    uri: COLLECTION_TRACKS_URI.into(),
                    kind: EntityKind::Playlist,
                    title: "Liked Songs".into(),
                    subtitle: "Collection".into(),
                    art: liked_songs_art(),
                    color: Some(0x7c5cff),
                    round: false,
                    track: None,
                })
            } else {
                None
            }
        }
        "Track" => {
            let uri = w
                .get("uri")
                .and_then(|u| u.as_str())
                .or_else(|| entity.get("uri").and_then(|u| u.as_str()))
                .unwrap_or("")
                .to_string();
            let track = parse_track(entity, &uri);
            Some(Card {
                uri: track.uri.clone(),
                kind: EntityKind::Track,
                title: track.title.clone(),
                subtitle: track.artist_names.clone(),
                art: track.art.clone(),
                color: track.color,
                round: false,
                track: Some(track),
            })
        }
        _ => None,
    }
}

fn parse_recent_entity(wrapper: &Value) -> Option<Card> {
    let outer = wrapper.get("entity").unwrap_or(wrapper);
    let data = outer.get("data")?;
    if data.get("__typename").and_then(Value::as_str) != Some("Entity") {
        return parse_card(outer);
    }
    let raw_uri = data
        .get("uri")
        .or_else(|| outer.get("_uri"))
        .or_else(|| outer.get("uri"))
        .and_then(Value::as_str)?;
    let uri = if raw_uri == "spotify:user:@:collection" || raw_uri == COLLECTION_TRACKS_URI {
        COLLECTION_TRACKS_URI
    } else {
        raw_uri
    };
    let title = data
        .pointer("/identityTrait/name")
        .and_then(Value::as_str)?;
    let kind_name = data
        .pointer("/entityTypeTrait/type")
        .and_then(Value::as_str)
        .unwrap_or("");
    let typed = data
        .pointer("/typedEntity/__typename")
        .and_then(Value::as_str)
        .unwrap_or("");
    let contributors = data
        .pointer("/identityTrait/contributors/items")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.get("name").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default();
    let visual = data.get("visualIdentityTrait").unwrap_or(&Value::Null);
    let mut art = image_set_any(visual);
    if art.sources.is_empty() {
        art = image_set_any(data.get("visuals").unwrap_or(&Value::Null));
    }
    let color = deep_color(visual).or_else(|| deep_color(data));
    let labelled = |label: &str| {
        if contributors.is_empty() {
            label.to_string()
        } else {
            format!("{label} · {contributors}")
        }
    };
    let (kind, round, subtitle) = if uri == COLLECTION_TRACKS_URI {
        (EntityKind::Playlist, false, "Collection".to_string())
    } else {
        match (kind_name, typed) {
            (_, "ArtistResponseWrapper") | ("ENTITY_TYPE_ARTIST", _) => {
                (EntityKind::Artist, true, "Artist".into())
            }
            (_, "AlbumResponseWrapper") | ("ENTITY_TYPE_ALBUM", _) => {
                (EntityKind::Album, false, labelled("Album"))
            }
            (_, "PlaylistResponseWrapper") | ("ENTITY_TYPE_PLAYLIST", _) => {
                (EntityKind::Playlist, false, labelled("Playlist"))
            }
            (_, "TrackResponseWrapper") | ("ENTITY_TYPE_TRACK", _) => {
                (EntityKind::Track, false, labelled("Track"))
            }
            (_, "PodcastOrAudiobookResponseWrapper")
            | ("ENTITY_TYPE_PODCAST", _)
            | ("ENTITY_TYPE_AUDIOBOOK", _) => (EntityKind::Other, false, labelled("Episode")),
            (_, "EpisodeOrChapterResponseWrapper") | ("ENTITY_TYPE_EPISODE", _) => {
                (EntityKind::Other, false, labelled("Episode"))
            }
            _ => (EntityKind::Other, false, String::new()),
        }
    };
    Some(Card {
        uri: uri.into(),
        kind,
        title: title.into(),
        subtitle,
        art,
        color,
        round,
        track: None,
    })
}

/// Adds a shelf, or its cards to the one of that name after the first `skip`. Spotify sends some
/// names twice, and a page tells its shelves apart by them.
fn add_shelf(shelves: &mut Vec<HomeSection>, skip: usize, new: HomeSection) {
    match shelves.iter_mut().skip(skip).find(|s| s.title == new.title) {
        Some(shelf) => {
            for c in new.cards {
                if shelf.cards.iter().all(|o| o.uri != c.uri) {
                    shelf.cards.push(c)
                }
            }
            // Neither of the two places has all of them.
            if shelf.uri != new.uri {
                shelf.uri.clear();
                shelf.total = shelf.cards.len()
            }
            shelf.recent |= new.recent;
            shelf.cut |= new.cut
        }
        None => shelves.push(new),
    }
}

/// The cards in a section of Home or of the page of a genre.
fn section_cards(section: &Value) -> Vec<Card> {
    let mut cards = Vec::new();
    for item in section.pointer("/sectionItems/items").and_then(Value::as_array).into_iter().flatten() {
        let Some(content) = item.get("content") else { continue };
        if content.get("__typename").and_then(Value::as_str) == Some("ListResponseWrapper") {
            let list = content.pointer("/data/items/items").and_then(Value::as_array);
            cards.extend(list.into_iter().flatten().filter_map(parse_recent_entity))
        } else {
            cards.extend(parse_card(content))
        }
    }
    cards
}

fn section_total(section: &Value) -> usize {
    section.pointer("/sectionItems/totalCount").and_then(Value::as_u64).unwrap_or(0) as usize
}

/// Where the next piece of a list begins, or nothing at its end.
fn next_offset(list: Option<&Value>) -> Option<u64> {
    list?.pointer("/pagingInfo/nextOffset").and_then(Value::as_u64).filter(|n| *n > 0)
}

/// A playlist in a shelf that is about music says what is in it, and not who made it.
fn told_card(content: &Value) -> Option<Card> {
    let card = parse_card(content).filter(|c| !c.uri.is_empty())?;
    let about = content.pointer("/data/description").and_then(Value::as_str).map(strip_html).filter(|s| !s.is_empty());
    Some(Card { subtitle: about.filter(|_| card.kind == EntityKind::Playlist).unwrap_or(card.subtitle), ..card })
}

/// A genre among the items of a page. Those that open something else than such a page are left out.
fn browse_tile(item: &Value) -> Option<BrowseCard> {
    let content = item.get("content").unwrap_or(item);
    let data = content.pointer("/data/data").filter(|d| d.get("cardRepresentation").is_some()).or_else(|| content.get("data")).unwrap_or(content);
    let text = |v: &Value, at: &str| v.pointer(at).and_then(Value::as_str).filter(|t| !t.is_empty()).map(str::to_string);
    let color = |v: &Value| v.pointer("/backgroundColor/hex").and_then(Value::as_str).and_then(parse_hex_color).unwrap_or(0x3B3B5C);
    if let Some(rep) = data.get("cardRepresentation") {
        let uri = item.get("uri").or_else(|| content.get("uri")).and_then(Value::as_str).unwrap_or("").to_string();
        let art = image_set_from_sources(rep.get("artwork").unwrap_or(&Value::Null));
        return Some(BrowseCard { uri, title: text(rep, "/title/transformedLabel")?, color: color(rep), art });
    }
    if data.get("__typename").and_then(Value::as_str) == Some("BrowseClientFeature") {
        let uri = text(data, "/featureUri").filter(|u| u.starts_with("spotify:page:") || u.starts_with("spotify:genre:"))?;
        let art = image_set_from_sources(data.get("artwork").or_else(|| data.get("iconOverlay")).unwrap_or(&Value::Null));
        return Some(BrowseCard { uri, title: text(data, "/title/transformedLabel")?, color: color(data), art });
    }
    None
}

/// A section of the page of a genre. Nothing where there is nothing in it that can be shown.
fn parse_genre_section(section: &Value) -> Option<GenreSection> {
    let data = section.get("data").unwrap_or(&Value::Null);
    let label = |at: &str| data.pointer(at).and_then(Value::as_str).unwrap_or("").to_string();
    let kind = data.get("__typename").and_then(Value::as_str).unwrap_or("");
    let items: Vec<&Value> = section.pointer("/sectionItems/items").and_then(Value::as_array).into_iter().flatten().collect();
    let tiles: Vec<BrowseCard> = items.iter().filter_map(|i| browse_tile(i)).collect();
    let cards: Vec<Card> = items.iter().filter_map(|i| told_card(i.get("content")?)).collect();
    // A grid may have a page of its own for all of it.
    let uri = section.get("targetLocation").and_then(Value::as_str).filter(|u| !u.is_empty()).or_else(|| section.get("uri").and_then(Value::as_str));
    (!tiles.is_empty() || !cards.is_empty()).then(|| GenreSection {
        shelf: HomeSection {
            title: label("/title/transformedLabel"),
            subtitle: label("/subtitle/transformedLabel"),
            cards,
            recent: false,
            uri: uri.unwrap_or("").to_string(),
            total: section_total(section),
            cut: false,
        },
        tiles,
        whole: kind == "BrowseGridSectionData",
        related: kind == "BrowseRelatedSectionData",
    })
}

/// One piece of the page of a genre, and where the next one begins.
pub fn parse_genre(v: &Value) -> (GenrePage, Option<u64>) {
    let page = v.pointer("/data/browse").unwrap_or(&Value::Null);
    let label = |at: &str| page.pointer(at).and_then(Value::as_str).unwrap_or("").to_string();
    let sections = page.get("sections");
    let items = sections.and_then(|s| s.get("items")).and_then(Value::as_array);
    let found = GenrePage {
        title: label("/header/title/transformedLabel"),
        subtitle: label("/header/subtitle/transformedLabel"),
        about: String::new(),
        color: page.pointer("/header/color/hex").and_then(Value::as_str).and_then(parse_hex_color),
        cut: false,
        sections: items.into_iter().flatten().filter_map(parse_genre_section).collect(),
    };
    (found, next_offset(sections))
}

pub fn parse_home(v: &Value) -> HomeData {
    let root = v.pointer("/data/home").unwrap_or(&Value::Null);
    let greeting = root
        .pointer("/greeting/transformedLabel")
        .or_else(|| root.pointer("/greeting/translatedBaseText"))
        .and_then(|g| g.as_str())
        .unwrap_or("Good evening")
        .to_string();
    let mut chips = Vec::new();
    if let Some(arr) = root.get("homeChips").and_then(|c| c.as_array()) {
        for chip in arr {
            let id = chip.get("id").and_then(|i| i.as_str()).unwrap_or("").to_string();
            let label = chip
                .pointer("/label/transformedLabel")
                .or_else(|| chip.pointer("/label/translatedBaseText"))
                .and_then(|l| l.as_str())
                .unwrap_or("")
                .to_string();
            if !label.is_empty() {
                chips.push(HomeChip { id, label });
            }
        }
    }
    let mut sections = Vec::new();
    if let Some(arr) = root
        .pointer("/sectionContainer/sections/items")
        .and_then(|s| s.as_array())
    {
        for section in arr {
            let data = section.get("data").unwrap_or(&Value::Null);
            let mut title = data
                .pointer("/title/transformedLabel")
                .or_else(|| data.pointer("/title/translatedBaseText"))
                .and_then(|t| t.as_str())
                .unwrap_or("")
                .to_string();
            if title.is_empty() {
                title = "Listen now".to_string();
            }
            let subtitle = data
                .pointer("/subtitle/transformedLabel")
                .and_then(|s| s.as_str())
                .unwrap_or("")
                .to_string();
            let cards = section_cards(section);
            if !cards.is_empty() {
                // The first one is the grid at the top, which has no name.
                add_shelf(&mut sections, 1, HomeSection {
                    title,
                    subtitle,
                    cards,
                    cut: false,
                    recent: data.get("__typename").and_then(Value::as_str) == Some("HomeRecentlyPlayedSectionData"),
                    uri: data
                        .pointer("/headerEntity/data")
                        .filter(|d| d.get("__typename").and_then(Value::as_str) == Some("Genre"))
                        .or(Some(section))
                        .and_then(|v| v.get("uri"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    total: section_total(section),
                });
            }
        }
    }
    HomeData {
        greeting,
        chips,
        sections,
    }
}

pub fn parse_browse(v: &Value) -> Vec<BrowseCard> {
    let mut out = Vec::new();
    if let Some(sections) = v
        .pointer("/data/browseStart/sections/items")
        .and_then(|s| s.as_array())
    {
        for s in sections {
            if let Some(items) = s
                .pointer("/sectionItems/items")
                .or_else(|| s.pointer("/data/sectionItems/items"))
                .and_then(|i| i.as_array())
            {
                out.extend(items.iter().filter_map(browse_tile));
            }
        }
    }
    out
}

/// Finds the first image `sources` set anywhere inside a nested value.
pub fn image_set_any(v: &Value) -> ImageSet {
    if let Some(found) = v.get("sources").filter(|s| s.is_array()) {
        let set = image_set_from_sources(found);
        if !set.sources.is_empty() {
            return set;
        }
    }
    match v {
        Value::Object(map) => {
            for val in map.values() {
                let found = image_set_any(val);
                if !found.sources.is_empty() {
                    return found;
                }
            }
            ImageSet::default()
        }
        Value::Array(arr) => {
            for val in arr {
                let found = image_set_any(val);
                if !found.sources.is_empty() {
                    return found;
                }
            }
            ImageSet::default()
        }
        _ => ImageSet::default(),
    }
}

pub fn parse_search(v: &Value, query: &str) -> SearchData {
    let sv = v.pointer("/data/searchV2").unwrap_or(&Value::Null);
    let mut out = SearchData {
        query: query.to_string(),
        ..Default::default()
    };
    for group in SearchGroup::ALL {
        let Some(g) = sv.get(group.field()) else {
            continue;
        };
        let next = if let Some(paging) = g.get("pagingInfo") {
            paging.get("nextOffset").and_then(Value::as_u64)
        } else {
            // The combined search has no paging. It also ranks a little
            // differently, so read the group from its start to miss nothing.
            let loaded = g.get("items").and_then(Value::as_array).map_or(0, Vec::len) as u64;
            let total = g.get("totalCount").and_then(Value::as_u64).unwrap_or(0);
            (loaded > 0 && total > loaded).then_some(0)
        };
        if let Some(next) = next {
            out.next.insert(group, next);
        }
    }
    if let Some(items) = sv
        .pointer("/topResultsV2/itemsV2")
        .and_then(|i| i.as_array())
    {
        for it in items {
            let item = it.get("item").unwrap_or(it);
            let entity = item.get("data").filter(|d| d.get("__typename").is_some());
            let typ = entity
                .and_then(|d| d.get("__typename"))
                .and_then(|t| t.as_str())
                .unwrap_or("");
            if typ == "Track" {
                let entity = entity.unwrap_or(item);
                if is_video_track(entity) {
                    continue;
                }
                let uri = item.get("uri").and_then(|u| u.as_str()).unwrap_or("");
                out.top = Some(TopResult::Track(parse_track(entity, uri)));
                break;
            }
            if let Some(card) = parse_card(item) {
                out.top = Some(TopResult::Card(card));
                break;
            }
        }
    }
    if let Some(items) = sv.pointer("/tracksV2/items").and_then(|i| i.as_array()) {
        for it in items {
            let item = it.get("item").unwrap_or(it);
            let entity = item.get("data").filter(|d| d.get("__typename").is_some());
            if let Some(entity) = entity {
                if entity.get("__typename").and_then(|t| t.as_str()) == Some("Track")
                    && !is_video_track(entity)
                {
                    let uri = item.get("uri").and_then(|u| u.as_str()).unwrap_or("");
                    out.tracks.push(parse_track(entity, uri));
                }
            }
        }
    }
    for (ptr, target) in [
        ("/albumsV2/items", 1usize),
        ("/artists/items", 2),
        ("/playlists/items", 3),
        ("/users/items", 4),
        ("/podcasts/items", 5),
        ("/audiobooks/items", 6),
        ("/episodes/items", 7),
        ("/authors/items", 8),
    ] {
        if let Some(items) = sv.pointer(ptr).and_then(|i| i.as_array()) {
            for it in items {
                if let Some(card) = parse_card(it) {
                    match target {
                        1 => out.albums.push(card),
                        2 => out.artists.push(card),
                        3 => out.playlists.push(card),
                        4 => out.profiles.push(card),
                        5 => out.podcasts.push(card),
                        6 => out.audiobooks.push(card),
                        7 => out.episodes.push(card),
                        8 => out.authors.push(card),
                        _ => {}
                    }
                }
            }
        }
    }
    out
}

pub fn decode_entities(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        rest = &rest[pos..];
        let Some(end) = rest.find(';') else {
            out.push_str(rest);
            return out;
        };
        let entity = &rest[1..end];
        let decoded = match entity {
            "amp" => Some('&'),
            "quot" => Some('"'),
            "apos" | "#x27" | "#X27" | "#39" => Some('\''),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "nbsp" => Some(' '),
            _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                u32::from_str_radix(&entity[2..], 16).ok().and_then(char::from_u32)
            }
            _ if entity.starts_with('#') => {
                entity[1..].parse::<u32>().ok().and_then(char::from_u32)
            }
            _ => None,
        };
        if let Some(c) = decoded {
            out.push(c);
            rest = &rest[end + 1..];
        } else {
            out.push('&');
            rest = &rest[1..];
        }
    }
    out.push_str(rest);
    out
}

pub fn strip_html(input: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for ch in input.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    decode_entities(&out.replace("&nbsp;", " "))
        .trim()
        .to_string()
}

pub fn parse_playlist_summary(v: &Value, uri: &str) -> PlaylistSummary {
    let attrs = v.get("attributes").unwrap_or(&Value::Null);
    let title = attrs
        .get("name")
        .and_then(|n| n.as_str())
        .unwrap_or("Playlist")
        .to_string();
    let description = attrs
        .get("description")
        .and_then(|d| d.as_str())
        .map(strip_html)
        .unwrap_or_default();
    let owner_raw = v.get("ownerUsername").and_then(|o| o.as_str()).unwrap_or("");
    let owner = if owner_raw.eq_ignore_ascii_case("spotify") {
        "Spotify".to_string()
    } else {
        owner_raw.to_string()
    };
    let mut art = image_set_from_picture_size(attrs.get("pictureSize").unwrap_or(&Value::Null));
    if art.sources.is_empty() && matches!(uri, LIKED_SONGS_URI | COLLECTION_TRACKS_URI) {
        art = liked_songs_art();
    }
    let length = v.get("length").and_then(|l| l.as_u64()).unwrap_or(0);
    PlaylistSummary {
        uri: uri.to_string(),
        title,
        description,
        owner,
        art,
        length,
    }
}

pub fn parse_playlist_page(v: &Value, uri: &str) -> PlaylistPage {
    let summary = parse_playlist_summary(v, uri);
    let total_tracks = summary.length;
    PlaylistPage {
        uri: uri.to_string(),
        title: summary.title,
        description: summary.description,
        owner_id: summary.owner.clone(),
        owner: summary.owner,
        art: summary.art,
        color: None,
        tracks: Vec::new(),
        uids: Vec::new(),
        members: Vec::new(),
        added_by: Vec::new(),
        total_tracks,
        total_ms: 0,
        feed: None,
        made_for: String::new(),
        public: None,
    }
}

pub fn parse_album(v: &Value, uri: &str) -> AlbumPage {
    let au = v.pointer("/data/albumUnion").unwrap_or(&Value::Null);
    let title = au
        .get("name")
        .and_then(|n| n.as_str())
        .unwrap_or("Album")
        .to_string();
    let artists = au
        .pointer("/artists/items")
        .and_then(|a| a.as_array())
        .map(|a| parse_artists_from_array(a))
        .unwrap_or_default();
    let artist_names = if artists.is_empty() {
        "Unknown artist".into()
    } else {
        artists
            .iter()
            .map(|a| a.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let art = image_set_from_sources(au.get("coverArt").unwrap_or(&Value::Null));
    let color = deep_color(au.get("coverArt").unwrap_or(&Value::Null)).or_else(|| deep_color(au));
    let mut tracks = Vec::new();
    if let Some(items) = au.pointer("/tracksV2/items").and_then(|i| i.as_array()) {
        for it in items {
            let track_val = it.get("track").unwrap_or(it);
            let mut track = parse_track(track_val, "");
            if track.art.sources.is_empty() {
                track.art = art.clone();
            }
            if track.color.is_none() {
                track.color = color;
            }
            if track.album.is_none() && !uri.is_empty() && track.uri != uri {
                track.album = Some(AlbumRef {
                    uri: uri.to_string(),
                    name: title.clone(),
                });
            }
            if track.artists.is_empty() && !artists.is_empty() {
                track.artists = artists.clone();
                track.artist_names = artist_names.clone();
            }
            tracks.push(track);
        }
    }
    let total_ms = tracks.iter().map(|t| t.duration_ms).sum();
    let year = au
        .pointer("/date/year")
        .and_then(|y| y.as_u64())
        .map(|y| y.to_string())
        .or_else(|| {
            au.pointer("/date/isoString")
                .and_then(|s| s.as_str())
                .and_then(|s| s.get(..4))
                .map(|s| s.to_string())
        })
        .or_else(|| {
            au.pointer("/releases/items/0/date/year")
                .and_then(|y| y.as_u64())
                .map(|y| y.to_string())
        })
        .unwrap_or_default();
    let album_type = title_case_kind(
        au.get("type")
            .or_else(|| au.pointer("/releases/items/0/type"))
            .and_then(|t| t.as_str())
            .unwrap_or("ALBUM"),
    );
    let label = au
        .get("label")
        .or_else(|| au.pointer("/releases/items/0/label"))
        .and_then(|l| l.as_str())
        .unwrap_or("")
        .to_string();
    let copyright = au
        .pointer("/copyright/items")
        .and_then(|i| i.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.get("text").and_then(|t| t.as_str()))
                .collect::<Vec<_>>()
                .join(" · ")
        })
        .unwrap_or_default();
    AlbumPage {
        uri: uri.to_string(),
        title,
        artists,
        artist_names,
        art,
        color,
        tracks,
        total_ms,
        year,
        album_type,
        label,
        copyright,
        feed: crate::feed::link(au),
    }
}

pub fn parse_artist(v: &Value, uri: &str) -> ArtistPage {
    let a = v.pointer("/data/artistUnion").unwrap_or(&Value::Null);
    let name = a
        .pointer("/profile/name")
        .and_then(|n| n.as_str())
        .unwrap_or("Artist")
        .to_string();
    let bio_html = a
        .pointer("/profile/biography/text")
        .and_then(|t| t.as_str())
        .unwrap_or_default()
        .to_string();
    let bio = strip_html(&bio_html);
    let bio_type = a
        .pointer("/profile/biography/type")
        .and_then(|t| t.as_str())
        .unwrap_or_default()
        .to_string();
    let monthly_listeners = a
        .pointer("/stats/monthlyListeners")
        .and_then(|m| m.as_u64())
        .unwrap_or(0);
    let followers = a
        .pointer("/stats/followers")
        .and_then(|f| f.as_u64())
        .unwrap_or(0);
    let art = image_set_from_sources(
        a.pointer("/visuals/avatarImage").unwrap_or(&Value::Null),
    );
    let header_art = a
        .get("headerImage")
        .and_then(|h| h.get("data"))
        .map(|d| image_set_from_sources(d))
        .unwrap_or_default();
    let verification = a.pointer("/onPlatformReputationTrait/verification");
    let verified = verification
        .and_then(|v| v.get("isVerified"))
        .and_then(Value::as_bool)
        .or_else(|| a.pointer("/profile/verified").and_then(Value::as_bool))
        .unwrap_or(false);
    let is_registered = verification
        .and_then(|v| v.get("isRegistered"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let external_links = a
        .pointer("/profile/externalLinks/items")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|it| {
                    let name = it.get("name").and_then(Value::as_str)?;
                    let url = it.get("url").and_then(Value::as_str)?;
                    Some(ArtistLink {
                        name: name.to_string(),
                        url: url.to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let top_cities = a
        .pointer("/stats/topCities/items")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|it| {
                    let city = it.get("city").and_then(Value::as_str)?;
                    let country = it.get("country").and_then(Value::as_str).unwrap_or("");
                    let listeners = it.get("numberOfListeners").and_then(Value::as_u64).unwrap_or(0);
                    Some(ArtistCity {
                        city: city.to_string(),
                        country: country.to_string(),
                        listeners,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let gallery = a
        .pointer("/visuals/gallery/items")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .map(|it| image_set_from_sources(it))
                .filter(|set| !set.sources.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let release_count = ["albums", "singles", "compilations"]
        .iter()
        .filter_map(|k| {
            a.pointer(&format!("/discography/{k}/totalCount"))
                .and_then(Value::as_u64)
        })
        .sum::<u64>();
    fn min_year(v: &Value) -> Option<u32> {
        let mut best: Option<u32> = None;
        match v {
            Value::Object(map) => {
                if let Some(y) = map.get("year").and_then(Value::as_u64) {
                    let y = y as u32;
                    best = Some(best.map_or(y, |b| b.min(y)));
                }
                for val in map.values() {
                    if let Some(y) = min_year(val) {
                        best = Some(best.map_or(y, |b| b.min(y)));
                    }
                }
            }
            Value::Array(items) => {
                for val in items {
                    if let Some(y) = min_year(val) {
                        best = Some(best.map_or(y, |b| b.min(y)));
                    }
                }
            }
            _ => {}
        }
        best
    }
    let early_year = min_year(a.pointer("/discography").unwrap_or(&Value::Null));
    let related = a
        .pointer("/relatedContent/relatedArtists/items")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|it| {
                    let it = it.get("data").unwrap_or(it);
                    let uri = it.get("uri").and_then(Value::as_str)?;
                    let name = it.pointer("/profile/name").and_then(Value::as_str)?;
                    let avatar = it.pointer("/visuals/avatarImage").unwrap_or(&Value::Null);
                    Some(Card {
                        uri: uri.to_string(),
                        kind: EntityKind::Artist,
                        title: name.to_string(),
                        subtitle: "Artist".into(),
                        art: image_set_from_sources(avatar),
                        color: deep_color(avatar),
                        round: true,
                        track: None,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let editorial_playlists = a
        .pointer("/relatedContent/featuringV2/items")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|it| {
                    let data = it.get("data")?;
                    if data.get("__typename").and_then(Value::as_str) != Some("Playlist") {
                        return None;
                    }
                    let name = data.get("name").and_then(Value::as_str)?;
                    Some(name.to_string())
                })
                .collect()
        })
        .unwrap_or_default();
    let featuring = a
        .pointer("/relatedContent/featuringV2/items")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(told_card)
        .filter(|c| c.kind == EntityKind::Playlist)
        .collect();
    let color = deep_color(a);
    let mut top_tracks: Vec<Track> = Vec::new();
    let mut top_albums: Vec<Option<&str>> = Vec::new();
    if let Some(items) = a
        .pointer("/discography/topTracks/items")
        .and_then(|i| i.as_array())
    {
        for it in items {
            let track_val = it.get("track").unwrap_or(it);
            let mut track = parse_track(track_val, "");
            if track.artists.is_empty() {
                track.artists.push(ArtistRef {
                    uri: uri.to_string(),
                    name: name.clone(),
                });
                track.artist_names = name.clone();
            }
            top_albums.push(track_val.pointer("/albumOfTrack/uri").and_then(Value::as_str));
            top_tracks.push(track);
        }
    }
    let mut albums: Vec<Card> = Vec::new();
    let mut singles: Vec<Card> = Vec::new();
    let mut compilations: Vec<Card> = Vec::new();
    let mut releases: HashMap<String, ReleaseFacts> = HashMap::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let artist_ref = ArtistRef {
        uri: uri.to_string(),
        name: name.clone(),
    };
    // The popular ones are of all kinds, so each record goes by its own.
    for (ptr, usual) in [
        ("/discography/albums/items", "Album"),
        ("/discography/singles/items", "Single"),
        ("/discography/compilations/items", "Compilation"),
        ("/discography/popularReleasesAlbums/items", "Album"),
    ] {
        for rel in release_values(a.pointer(ptr)) {
            let Some(card) = parse_album_release_card(rel, Some(&artist_ref)) else {
                continue;
            };
            if seen.insert(card.uri.clone()) {
                let mut facts = release_facts(rel);
                if rel.get("type").and_then(Value::as_str).is_none() {
                    facts.kind = usual.into();
                }
                let key = card.uri.clone();
                match facts.kind.as_str() {
                    "Single" | "EP" => singles.push(card),
                    "Compilation" => compilations.push(card),
                    _ => albums.push(card),
                }
                releases.insert(key, facts);
            }
        }
    }
    // Also where the popular ones came in between.
    for group in [&mut albums, &mut singles, &mut compilations] {
        newest_first(group, &releases)
    }
    let popular = release_values(a.pointer("/discography/popularReleasesAlbums/items")).into_iter().filter_map(|rel| parse_album_release_card(rel, Some(&artist_ref))).collect();
    let latest = a.pointer("/discography/latest").and_then(|rel| {
        let card = parse_album_release_card(rel, Some(&artist_ref))?;
        releases.entry(card.uri.clone()).or_insert_with(|| release_facts(rel));
        Some(card)
    });
    let mut appears_on: Vec<Card> = Vec::new();
    for rel in release_values(a.pointer("/relatedContent/appearsOn/items")) {
        let Some(mut card) = parse_album_release_card(rel, None) else {
            continue;
        };
        if seen.insert(card.uri.clone()) {
            releases.insert(card.uri.clone(), release_facts(rel));
            let by = parse_artists(rel);
            if !by.is_empty() {
                card.subtitle = by.iter().map(|a| a.name.as_str()).collect::<Vec<_>>().join(", ");
            }
            appears_on.push(card);
        }
    }
    // The songs come without the names of their albums, which are on this page as well.
    for (track, album) in top_tracks.iter_mut().zip(top_albums) {
        if track.album.is_none() {
            let own = albums.iter().chain(&singles).chain(&compilations).chain(&latest).find(|c| Some(c.uri.as_str()) == album);
            track.album = own.map(|c| AlbumRef { uri: c.uri.clone(), name: c.title.clone() });
        }
    }
    ArtistPage {
        cut: false,
        uri: uri.to_string(),
        name,
        bio,
        bio_html,
        bio_type,
        monthly_listeners,
        followers,
        art,
        header_art,
        color,
        top_tracks,
        albums,
        singles,
        compilations,
        popular,
        verified,
        is_registered,
        external_links,
        top_cities,
        gallery,
        release_count,
        early_year,
        editorial_playlists,
        featuring,
        related,
        appears_on,
        latest,
        releases,
        feed: crate::feed::link(a),
    }
}

pub fn parse_track_credits(v: &Value) -> TrackCredits {
    let trait_val = v.pointer("/data/trackUnion/creditsTrait").unwrap_or(&Value::Null);
    let mut groups: Vec<CreditGroup> = Vec::new();
    if let Some(items) = trait_val
        .pointer("/contributors/items")
        .and_then(Value::as_array)
    {
        for item in items {
            let name = item.get("name").and_then(Value::as_str).unwrap_or("");
            if name.is_empty() {
                continue;
            }
            let role = item.get("role").and_then(Value::as_str).unwrap_or("").to_string();
            let group = item
                .pointer("/roleGroup/name")
                .and_then(Value::as_str)
                .unwrap_or("Credits");
            let person = CreditPerson {
                name: name.to_string(),
                role,
                uri: item
                    .get("uri")
                    .and_then(Value::as_str)
                    .filter(|u| !u.is_empty())
                    .map(String::from),
            };
            if let Some(existing) = groups.iter_mut().find(|g| g.name == group) {
                existing.people.push(person);
            } else {
                groups.push(CreditGroup {
                    name: group.to_string(),
                    people: vec![person],
                });
            }
        }
    }
    let sources = trait_val
        .pointer("/sources/items")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.get("name").and_then(Value::as_str))
                .filter(|name| !name.is_empty())
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();
    TrackCredits { groups, sources }
}

pub async fn load_track_credits(
    pf: &Pathfinder,
    track_uri: &str,
) -> Result<TrackCredits, SpotifyError> {
    let def = rustify_proto::graphql::find("queryTrackCreditsGroupedModal")
        .ok_or_else(|| SpotifyError::Status {
            status: 0,
            body: "missing queryTrackCreditsGroupedModal definition".into(),
        })?;
    let v = pf
        .query(
            def.name,
            def.hash,
            serde_json::json!({ "trackUri": track_uri }),
        )
        .await?;
    crate::pathfinder::ensure_no_errors(&v)?;
    Ok(parse_track_credits(&v))
}

pub fn parse_uri_kind(uri: &str) -> (EntityKind, String) {
    if let Some(id) = uri.strip_prefix("spotify:track:") {
        (EntityKind::Track, id.to_string())
    } else if let Some(id) = uri.strip_prefix("spotify:album:") {
        (EntityKind::Album, id.to_string())
    } else if let Some(id) = uri.strip_prefix("spotify:artist:") {
        (EntityKind::Artist, id.to_string())
    } else if let Some(id) = uri.strip_prefix("spotify:playlist:") {
        (EntityKind::Playlist, id.to_string())
    } else {
        (EntityKind::Other, uri.to_string())
    }
}

pub fn format_ms(ms: u64) -> String {
    let total = ms / 1000;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

pub fn format_duration_long(ms: u64) -> String {
    let total_min = ms / 60000;
    let h = total_min / 60;
    let m = total_min % 60;
    if h > 0 {
        format!("{h} hr {m} min")
    } else {
        format!("{m} min")
    }
}

pub fn format_count(n: u64) -> String {
    fn comma(n: u64) -> String {
        let s = n.to_string();
        let mut out = String::new();
        for (i, ch) in s.chars().enumerate() {
            if i > 0 && (s.len() - i) % 3 == 0 {
                out.push(',');
            }
            out.push(ch);
        }
        out
    }
    comma(n)
}

pub fn ellipsize(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        text.to_string()
    } else {
        let mut s: String = text.chars().take(max_chars.saturating_sub(1)).collect();
        s.push('…');
        s
    }
}

// ---------------------------------------------------------------------------
// Async catalog loaders

use crate::pathfinder::SECTION_PAGE;
use crate::{ApiClient, Pathfinder, SpClient, SpotifyError};

/// Fetches a single track through persisted GraphQL (`getTrack`).
pub async fn load_track(pf: &Pathfinder, uri: &str) -> Result<Track, SpotifyError> {
    let v = pf.get_track(uri).await?;
    let t = v.pointer("/data/trackUnion").unwrap_or(&v);
    Ok(parse_track(t, uri))
}

/// Used when the system does not say which time zone it is in.
pub const DEFAULT_TIME_ZONE: &str = "UTC";

/// Loads Home for the system's time zone, which decides the greeting and the
/// shelves for the time of day.
pub async fn load_home(pf: &Pathfinder, facet: &str) -> Result<HomeData, SpotifyError> {
    let zone = crate::time_zone::local();
    load_home_tz(pf, facet, zone.as_deref().unwrap_or(DEFAULT_TIME_ZONE)).await
}

pub async fn load_home_tz(
    pf: &Pathfinder,
    facet: &str,
    time_zone: &str,
) -> Result<HomeData, SpotifyError> {
    let v = pf.home(facet, time_zone).await?;
    Ok(parse_home(&v))
}

pub async fn load_browse(pf: &Pathfinder) -> Result<Vec<BrowseCard>, SpotifyError> {
    let v = pf.browse_all().await?;
    Ok(parse_browse(&v))
}

/// Most pieces of a list that are asked for, so that no page goes on for ever.
const MOST_PIECES: usize = 8;
/// How long it takes until a piece that failed is asked for once more.
const AGAIN_AFTER: std::time::Duration = std::time::Duration::from_millis(400);

/// The answer to `ask`, which gets a second chance.
async fn twice<T, F: std::future::Future<Output = Result<T, SpotifyError>>>(ask: impl Fn() -> F) -> Result<T, SpotifyError> {
    if let Ok(v) = ask().await {
        return Ok(v);
    }
    tokio::time::sleep(AGAIN_AFTER).await;
    ask().await
}

/// The page of a genre, or one section of such a page with all that is in it.
pub async fn load_genre(pf: &Pathfinder, uri: &str) -> Result<GenrePage, SpotifyError> {
    if uri.starts_with("spotify:section:") {
        let section = load_genre_section(pf, uri).await?;
        return Ok(GenrePage { title: section.shelf.title.clone(), subtitle: section.shelf.subtitle.clone(), cut: section.shelf.cut, sections: vec![section], ..Default::default() });
    }
    let (mut page, mut next) = parse_genre(&pf.browse_page(uri, 0).await?);
    for _ in 1..MOST_PIECES {
        let Some(at) = next else { break };
        // Without an answer the sections that are there already have to do.
        let Ok(v) = twice(|| pf.browse_page(uri, at)).await else {
            page.cut = true;
            break;
        };
        let (more, then) = parse_genre(&v);
        page.sections.extend(more.sections);
        next = then.filter(|n| *n > at);
    }
    if let [only] = &mut page.sections[..] {
        // Nothing else is on the page, so all of that section is.
        if !only.whole && !only.related {
            if let Ok(all) = load_genre_section(pf, &only.shelf.uri).await {
                page.cut |= all.shelf.cut;
                *only = all
            }
        }
    }
    if page.sections.is_empty() && page.title.is_empty() {
        return Err(nothing_there());
    }
    page.name_shelves();
    Ok(page)
}

fn nothing_there() -> SpotifyError {
    SpotifyError::Status { status: 404, body: "nothing is on this page".into() }
}

async fn load_genre_section(pf: &Pathfinder, uri: &str) -> Result<GenreSection, SpotifyError> {
    let piece = |v: &Value| v.pointer("/data/browseSection").and_then(parse_genre_section);
    let mut all = piece(&pf.browse_section(uri, 0).await?).ok_or_else(nothing_there)?;
    // Some have hundreds of cards, so the rest is asked for at the same time.
    let mut asked = tokio::task::JoinSet::new();
    for n in 1..(all.shelf.total as u64).div_ceil(SECTION_PAGE).min(MOST_PIECES as u64) {
        let (pf, uri) = (pf.clone(), uri.to_string());
        asked.spawn(async move { (n, twice(|| pf.browse_section(&uri, n * SECTION_PAGE)).await) });
    }
    let mut rest: Vec<(u64, GenreSection)> = Vec::new();
    while let Some(done) = asked.join_next().await {
        // Without one of the answers the others have to do.
        match done {
            Ok((n, Ok(v))) => rest.extend(piece(&v).map(|s| (n, s))),
            _ => all.shelf.cut = true,
        }
    }
    rest.sort_by_key(|p| p.0);
    for (_, s) in rest {
        all.tiles.extend(s.tiles);
        all.shelf.cards.extend(s.shelf.cards)
    }
    all.shelf.uri.clear();
    Ok(GenreSection { whole: true, related: false, ..all })
}

/// The strings in field `n` of an answer of `extended-metadata` for one entity.
fn trait_string(raw: &Result<Vec<u8>, SpotifyError>, n: u32) -> Option<String> {
    let entries = crate::mix::entries(raw.as_ref().ok()?).ok()?;
    let fields = parse_fields(entries.first()?.1).ok()?;
    first_bytes(&fields, n).map(|b| String::from_utf8_lossy(b).into_owned()).filter(|s| !s.is_empty())
}

/// The addresses of the books in the list of what an author has released.
fn released_books(raw: &[u8]) -> Result<Vec<String>, SpotifyError> {
    let mut out = Vec::new();
    for (_, value) in crate::mix::entries(raw)? {
        for book in parse_fields(value)?.into_iter().filter(|f| f.num == 1 && f.wire == 2) {
            let fields = parse_fields(book.bytes)?;
            let uri = fields.iter().filter(|f| f.wire == 2).filter_map(|f| std::str::from_utf8(f.bytes).ok()).find(|s| s.starts_with("spotify:"));
            out.extend(uri.map(str::to_string))
        }
    }
    Ok(out)
}

/// An author with all of their audiobooks.
pub async fn load_author(sp: &SpClient, pf: &Pathfinder, uri: &str) -> Result<GenrePage, SpotifyError> {
    /// Kinds of `extended-metadata`.
    const IDENTITY: u64 = 178;
    const RELEASES: u64 = 189;
    let who = [uri];
    let (identity, releases) = tokio::join!(sp.extended_metadata(&who, IDENTITY), sp.extended_metadata(&who, RELEASES));
    let title = trait_string(&identity, 2).unwrap_or_default();
    let books = releases.and_then(|r| released_books(&r)).unwrap_or_default();
    let (mut cards, mut cut): (Vec<Card>, bool) = (Vec::new(), false);
    for some in books.chunks(SECTION_PAGE as usize).take(MOST_PIECES) {
        // Without one of the answers the others have to do.
        let Ok(v) = twice(|| pf.audiobooks(some)).await else {
            cut = true;
            continue;
        };
        cards.extend(v.pointer("/data/podcasts").and_then(Value::as_array).into_iter().flatten().filter_map(parse_card))
    }
    if cards.is_empty() && !title.is_empty() {
        // Spotify has no list for many authors, but the search finds what they wrote.
        let name = title.to_lowercase();
        let found = load_search(pf, &title).await.map(|s| s.audiobooks).unwrap_or_default();
        cards.extend(found.into_iter().filter(|c| c.subtitle.to_lowercase().contains(&name)))
    }
    if cards.is_empty() && title.is_empty() {
        return Err(nothing_there());
    }
    let shelf = HomeSection { total: cards.len(), cards, ..Default::default() };
    Ok(GenrePage {
        title,
        subtitle: String::new(),
        about: trait_string(&identity, 3).map(|s| strip_html(&s)).unwrap_or_default(),
        color: None,
        sections: vec![GenreSection { shelf, whole: true, ..Default::default() }],
        cut,
    })
}

/// A shelf of Home with all that is in it.
pub async fn load_home_section(pf: &Pathfinder, uri: &str) -> Result<HomeSection, SpotifyError> {
    let zone = crate::time_zone::local();
    let zone = zone.as_deref().unwrap_or(DEFAULT_TIME_ZONE);
    let mut all = HomeSection::default();
    let mut at = 0;
    for _ in 0..MOST_PIECES {
        let v = match twice(|| pf.home_section(uri, zone, at)).await {
            Err(e) if all.cards.is_empty() => return Err(e),
            Err(_) => {
                all.cut = true;
                break;
            }
            Ok(v) => v,
        };
        let Some(section) = v.pointer("/data/homeSections/sections/0") else { break };
        let label = |at: &str| section.pointer(at).and_then(Value::as_str).unwrap_or("").to_string();
        if all.title.is_empty() {
            all.title = label("/data/title/transformedLabel");
            all.subtitle = label("/data/subtitle/transformedLabel")
        }
        all.cards.extend(section_cards(section));
        match next_offset(section.get("sectionItems")).filter(|n| *n > at) {
            Some(next) => at = next,
            None => break,
        }
    }
    if all.cards.is_empty() {
        return Err(nothing_there());
    }
    Ok(HomeSection { uri: uri.to_string(), total: all.cards.len(), ..all })
}

/// All that is in a shelf of an artist, and the name of the artist.
pub async fn load_artist_shelf(pf: &Pathfinder, uri: &str, shelf: ArtistShelf) -> Result<(String, Vec<Card>), SpotifyError> {
    let page = parse_artist(&pf.artist_shelf(uri, shelf).await?, uri);
    let cards = match shelf {
        ArtistShelf::AppearsOn => page.appears_on,
        ArtistShelf::Related => page.related,
        ArtistShelf::Featuring => page.featuring,
    };
    if cards.is_empty() { Err(nothing_there()) } else { Ok((page.name, cards)) }
}

pub async fn load_search(pf: &Pathfinder, query: &str) -> Result<SearchData, SpotifyError> {
    Ok(load_search_with_shows(pf, query).await?.0)
}

/// Loads one page of a result group. `next` of the returned data has the offset
/// of the page after it, or nothing at the end.
pub async fn load_search_page(
    pf: &Pathfinder,
    query: &str,
    group: SearchGroup,
    offset: u64,
) -> Result<SearchData, SpotifyError> {
    let limit = SearchGroup::PAGE.min(SearchGroup::END.saturating_sub(offset));
    if limit == 0 {
        return Ok(SearchData::default());
    }
    let v = pf.search_group(group.operation(), query, offset, limit).await?;
    let mut data = parse_search(&v, query);
    data.next
        .retain(|g, next| *g == group && *next > offset && *next < SearchGroup::END);
    Ok(data)
}

/// Keep the music-only SearchData API stable while sharing one desktop request.
pub async fn load_search_with_shows(pf: &Pathfinder, query: &str) -> Result<(SearchData, Vec<Card>), SpotifyError> {
    let v = pf.search_desktop(query).await?;
    let data = parse_search(&v, query);
    let mut spoken = data.podcasts.clone();
    spoken.extend(data.audiobooks.clone());
    spoken.extend(data.episodes.clone());
    Ok((data, spoken))
}

pub async fn load_album(pf: &Pathfinder, uri: &str) -> Result<AlbumPage, SpotifyError> {
    load_album_pages(uri, |offset| pf.get_album_page(uri, offset)).await
}

/// Collects all pages of an album. The first one must load; if a later one
/// fails, the error is returned rather than an album that looks complete.
async fn load_album_pages<F>(
    uri: &str,
    fetch: impl Fn(usize) -> F,
) -> Result<AlbumPage, SpotifyError>
where
    F: std::future::Future<Output = Result<Value, SpotifyError>>,
{
    let items = |v: &Value| {
        v.pointer("/data/albumUnion/tracksV2/items")
            .and_then(Value::as_array)
            .map_or(0, Vec::len)
    };
    // More tracks than any release has; only guards against a broken reply.
    const MAX_TRACKS: usize = 5000;
    // A reply can carry an error for one field next to a usable list.
    let fetch = |offset| {
        let reply = fetch(offset);
        async move {
            let reply = reply.await?;
            if items(&reply) == 0 {
                crate::pathfinder::ensure_no_errors(&reply)?;
            }
            Ok::<_, SpotifyError>(reply)
        }
    };
    let first = fetch(0).await?;
    let mut album = parse_album(&first, uri);
    let total = first
        .pointer("/data/albumUnion/tracksV2/totalCount")
        .and_then(Value::as_u64)
        .map(|n| n as usize);
    let page = crate::pathfinder::ALBUM_PAGE;
    let mut last = items(&first);
    let mut seen = last;
    // Without a total, a full page means there may be another one.
    while last > 0 && seen < MAX_TRACKS && total.map_or(last >= page, |total| seen < total) {
        let reply = fetch(seen).await?;
        last = items(&reply);
        seen += last;
        let mut next = parse_album(&reply, uri);
        album.total_ms += next.total_ms;
        album.tracks.append(&mut next.tracks);
    }
    Ok(album)
}

pub async fn load_artist(pf: &Pathfinder, uri: &str) -> Result<ArtistPage, SpotifyError> {
    let v = pf.artist_overview(uri).await?;
    Ok(parse_artist(&v, uri))
}

fn newest_first(cards: &mut [Card], releases: &HashMap<String, ReleaseFacts>) {
    cards.sort_by_cached_key(|c| std::cmp::Reverse(releases.get(&c.uri).map(|f| (f.year, f.date.clone()))))
}

/// The page of an artist with all of the records, of which it usually has only the first ones.
pub async fn load_artist_records(pf: &Pathfinder, uri: &str) -> Result<ArtistPage, SpotifyError> {
    const PIECE: u64 = 50;
    /// Some have thousands of records, and those are not all asked for at the same time.
    const AT_ONCE: usize = 4;
    let ask = |at: u64| async move { twice(|| pf.artist_discography_all(uri, at, PIECE)).await };
    let (page, first) = tokio::join!(load_artist(pf, uri), ask(0));
    let mut page = page?;
    // Without an answer those that are there already have to do.
    let Ok(first) = first else {
        page.cut = true;
        return Ok(page);
    };
    let total = add_records(&mut page, &first);
    let rest: Vec<u64> = (1..total.div_ceil(PIECE)).map(|n| n * PIECE).collect();
    for some in rest.chunks(AT_ONCE) {
        let at = |n: usize| async move { Some(ask(*some.get(n)?).await) };
        let answers: [_; AT_ONCE] = tokio::join!(at(0), at(1), at(2), at(3)).into();
        let mut more = false;
        for answer in answers.into_iter().flatten() {
            match answer {
                Ok(v) => more |= add_records(&mut page, &v) > 0,
                Err(_) => page.cut = true,
            }
        }
        // Nobody answers any more, or there are fewer than was said.
        if !more {
            break;
        }
    }
    Ok(page)
}
/// Adds the records of `v` that are not on the page yet. Returns how many the artist has in all, or 0
/// where there are none in it.
fn add_records(page: &mut ArtistPage, v: &Value) -> u64 {
    let Some(all) = v.pointer("/data/artistUnion/discography/all") else { return 0 };
    let records = release_values(all.get("items"));
    if records.is_empty() {
        return 0;
    }
    let by = ArtistRef { uri: page.uri.clone(), name: page.name.clone() };
    let mut seen: std::collections::HashSet<String> = page.albums.iter().chain(&page.singles).chain(&page.compilations).map(|c| c.uri.clone()).collect();
    for rel in records {
        let Some(card) = parse_album_release_card(rel, Some(&by)).filter(|c| seen.insert(c.uri.clone())) else { continue };
        let facts = release_facts(rel);
        let group = match facts.kind.as_str() {
            "Single" | "EP" => &mut page.singles,
            "Compilation" => &mut page.compilations,
            _ => &mut page.albums,
        };
        page.releases.insert(card.uri.clone(), facts);
        group.push(card)
    }
    for group in [&mut page.albums, &mut page.singles, &mut page.compilations] {
        newest_first(group, &page.releases)
    }
    all.get("totalCount").and_then(Value::as_u64).unwrap_or(0)
}

/// Finds the earliest release year by reading the tail page of the artist's
/// discography. Returns `None` when the query is unavailable.
pub async fn load_artist_first_year(
    pf: &Pathfinder,
    uri: &str,
    total: u64,
) -> Option<u32> {
    let offset = total.saturating_sub(10);
    let v = pf.artist_discography_all(uri, offset, 10).await.ok()?;
    fn min_year(v: &Value) -> Option<u32> {
        let mut best: Option<u32> = None;
        match v {
            Value::Object(map) => {
                if let Some(y) = map.get("year").and_then(Value::as_u64) {
                    let y = y as u32;
                    best = Some(best.map_or(y, |b| b.min(y)));
                }
                for val in map.values() {
                    if let Some(y) = min_year(val) {
                        best = Some(best.map_or(y, |b| b.min(y)));
                    }
                }
            }
            Value::Array(items) => {
                for val in items {
                    if let Some(y) = min_year(val) {
                        best = Some(best.map_or(y, |b| b.min(y)));
                    }
                }
            }
            _ => {}
        }
        best
    }
    min_year(v.pointer("/data/artistUnion/discography/all").unwrap_or(&v))
}

fn track_lookup(v: &Value, uri: &str) -> Option<Track> {
    crate::pathfinder::ensure_no_errors(v).ok()?;
    let data = v.pointer("/data/trackUnion")?;
    // parse_track supplies a title and assumes playability for missing fields.
    if data.get("name").and_then(Value::as_str).is_none()
        && data.pointer("/playability/playable").and_then(Value::as_bool) != Some(false)
    {
        return None;
    }
    Some(parse_track(data, uri))
}

/// One result per requested URI in order. A failed request has no result,
/// while a track Spotify marks as unplayable still has metadata.
pub async fn load_track_results(api: &ApiClient, uris: &[String]) -> Vec<Option<Track>> {
    let mut tracks: Vec<Option<Track>> = Vec::with_capacity(uris.len());
    for chunk in uris.chunks(48) {
        let mut handles = Vec::new();
        for (i, u) in chunk.iter().enumerate() {
            let api2 = api.clone();
            let uri2 = u.clone();
            handles.push(tokio::spawn(async move {
                let pf = Pathfinder::new(api2);
                let res = pf.get_track(&uri2).await.ok().and_then(|v| track_lookup(&v, &uri2));
                (i, res)
            }));
        }
        let mut chunk_out: Vec<Option<Option<Track>>> = vec![None; chunk.len()];
        for h in handles {
            if let Ok((i, res)) = h.await {
                if i < chunk_out.len() {
                    chunk_out[i] = Some(res);
                }
            }
        }
        for out in chunk_out {
            tracks.push(out.flatten());
        }
    }
    tracks
}

async fn fetch_tracks_concurrent(api: &ApiClient, uris: &[String]) -> Vec<Track> {
    load_track_results(api, uris)
        .await
        .into_iter()
        .enumerate()
        .map(|(i, t)| {
            t.unwrap_or_else(|| Track {
                uri: uris.get(i).cloned().unwrap_or_default(),
                title: "Unavailable track".into(),
                artist_names: "Unavailable".into(),
                playable: false,
                ..Default::default()
            })
        })
        .collect()
}

/// Canonical Spotify artwork for the Liked Songs collection, used by both
/// Home cards and the collection page so the icon never changes on open.
pub fn liked_songs_art() -> ImageSet {
    ImageSet {
        sources: vec![
            ImageSource {
                url: "https://misc.scdn.co/liked-songs/liked-songs-300.png".into(),
                width: Some(300),
                height: Some(300),
            },
            ImageSource {
                url: "https://misc.scdn.co/liked-songs/liked-songs-640.png".into(),
                width: Some(640),
                height: Some(640),
            },
        ],
    }
}

/// Canonical URI of the signed-in user's Liked Songs collection.
pub const COLLECTION_TRACKS_URI: &str = "spotify:collection:tracks";

/// Virtual playlist id Spotify serves for the signed-in user's Liked Songs
/// (`GET /playlist/v2/playlist/37i9dQZF1F5p3rmiWPIYgZ?format=json`). It works
/// with the regular desktop bearer token on free accounts and returns the
/// collection's full track list in `contents.items`.
pub const LIKED_SONGS_PLAYLIST_ID: &str = "37i9dQZF1F5p3rmiWPIYgZ";

/// Virtual playlist URI used by Spotify as the playback context for Liked Songs.
pub const LIKED_SONGS_URI: &str = "spotify:playlist:37i9dQZF1F5p3rmiWPIYgZ";

/// Virtual playlist id for the signed-in user's "Your Episodes" list.
pub const YOUR_EPISODES_PLAYLIST_ID: &str = "37i9dQZF1FgnTBfUlzkeKt";

/// Maps canonical collection/playlist URIs to the id accepted by spclient.
fn playlist_id_from_uri(uri: &str) -> &str {
    match uri {
        COLLECTION_TRACKS_URI | "spotify:collection" => LIKED_SONGS_PLAYLIST_ID,
        _ => uri.strip_prefix("spotify:playlist:").unwrap_or(uri),
    }
}

fn gql_playlist_uri(uri: &str) -> &str {
    match uri {
        COLLECTION_TRACKS_URI | "spotify:collection" => LIKED_SONGS_URI,
        _ => uri,
    }
}

/// Name and username of a playlist owner. Newer accounts have a generated
/// username, so it is shown only when there is no name.
fn owner_names(owner: Option<&Value>) -> (String, String) {
    let field = |key| {
        owner
            .and_then(|o| o.get(key))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    let id = field("username").unwrap_or("");
    let name = if id.eq_ignore_ascii_case("spotify") {
        "Spotify"
    } else {
        // "You" marks the viewer's own playlists.
        field("name").filter(|n| *n != "You").unwrap_or(id)
    };
    (name.to_string(), id.to_string())
}

fn playlist_member(user: &Value) -> Option<PlaylistMember> {
    let username = user.get("username").and_then(Value::as_str).map(str::trim).unwrap_or("");
    let raw_name = user.get("name").and_then(Value::as_str).map(str::trim).unwrap_or("");
    if username.is_empty() && raw_name.is_empty() {
        return None;
    }
    let id = if username.is_empty() { raw_name } else { username };
    let name = if id.eq_ignore_ascii_case("spotify") {
        "Spotify"
    } else if raw_name.is_empty() || raw_name == "You" {
        id
    } else {
        raw_name
    };
    Some(PlaylistMember {
        name: name.to_string(),
        username: id.to_string(),
    })
}

fn normalize_playlist_owner(page: &mut PlaylistPage, viewer: Option<&str>) {
    if page.owner.is_empty() {
        page.owner = "Unknown".to_string();
    } else if viewer
        .map(|v| v.eq_ignore_ascii_case(&page.owner_id))
        .unwrap_or(false)
    {
        page.owner = "You".to_string();
    }
    if let Some(viewer) = viewer.filter(|v| !v.is_empty()) {
        for member in page.members.iter_mut().chain(page.added_by.iter_mut()) {
            if member.username.eq_ignore_ascii_case(viewer) {
                member.name = "You".into();
            }
        }
    }
}

/// The account a playlist of Spotify was made for, as it is written in the attributes of the list.
fn made_for(pl: &Value) -> String {
    let all = pl.get("attributes").and_then(Value::as_array);
    let text = |a: &Value, key: &str| a.get(key).and_then(Value::as_str).unwrap_or("").to_owned();
    let of = |key: &str| all.into_iter().flatten().find(|a| text(a, "key") == key).map(|a| text(a, "value")).unwrap_or_default();
    if of("madeFor.displayed") == "0" { String::new() } else { of("madeFor.username") }
}
/// Nobody else sees a list whose other visitors are blocked.
fn is_public(pl: &Value) -> Option<bool> {
    let level = pl.get("basePermission")?.as_str()?;
    Some(!level.eq_ignore_ascii_case("BLOCKED"))
}

fn graphql_playlist_meta(pl: &Value, uri: &str) -> PlaylistPage {
    let title = pl
        .get("name")
        .and_then(|n| n.as_str())
        .unwrap_or("Playlist")
        .to_string();
    let description = pl
        .get("description")
        .and_then(|d| d.as_str())
        .map(strip_html)
        .unwrap_or_default();
    let (owner, owner_id) = owner_names(pl.pointer("/ownerV2/data"));
    let art = pl
        .get("images")
        .map(image_set_from_images)
        .unwrap_or_default();
    let total_tracks = pl
        .pointer("/content/totalCount")
        .and_then(|x| x.as_u64())
        .or_else(|| pl.get("length").and_then(|x| x.as_u64()))
        .unwrap_or(0);
    let members = pl
        .pointer("/members/items")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.pointer("/user/data").and_then(playlist_member))
                .collect()
        })
        .unwrap_or_default();
    PlaylistPage {
        uri: uri.to_string(),
        title,
        description,
        owner,
        owner_id,
        art,
        color: None,
        tracks: Vec::new(),
        uids: Vec::new(),
        members,
        added_by: Vec::new(),
        total_tracks,
        total_ms: 0,
        feed: crate::feed::link(pl),
        made_for: made_for(pl),
        public: is_public(pl),
    }
}

/// Extracts the ISO timestamp from a GraphQL playlist/library item's `addedAt`. The songs of a radio
/// were never added by anybody, and come with the first second of 1970.
fn parse_added_at(item: &Value) -> String {
    item.pointer("/addedAt/isoString")
        .and_then(|s| s.as_str())
        .filter(|s| !s.starts_with("1970-01-01"))
        .unwrap_or("")
        .to_string()
}

/// Appends tracks/uids from one `fetchPlaylist` page. Returns the raw item count
/// (including non-track episodes) used to advance the offset.
pub fn parse_graphql_playlist_page(pl: &Value, page: &mut PlaylistPage) -> usize {
    let items = pl
        .pointer("/content/items")
        .and_then(|i| i.as_array())
        .map(|a| a.as_slice())
        .unwrap_or(&[]);
    for it in items {
        let Some(data) = it.pointer("/itemV2/data") else {
            continue;
        };
        if data.get("__typename").and_then(|t| t.as_str()) != Some("Track") {
            continue;
        }
        let fallback = data
            .get("uri")
            .and_then(|u| u.as_str())
            .or_else(|| it.pointer("/itemV2/data/uri").and_then(|u| u.as_str()))
            .unwrap_or("");
        let mut track = parse_track(data, fallback);
        track.added_at = parse_added_at(it);
        if track.art.sources.is_empty() && !page.art.sources.is_empty() {
            // keep empty so the loader can fall back to the first track's art
        }
        page.uids.push(
            it.get("uid")
                .and_then(|u| u.as_str())
                .unwrap_or("")
                .to_string(),
        );
        page.added_by.push(
            it.pointer("/addedBy/data")
                .and_then(playlist_member)
                .unwrap_or_default(),
        );
        page.tracks.push(std::mem::take(&mut track));
    }
    items.len()
}

async fn fetch_graphql_playlist_page(
    pf: &Pathfinder,
    uri: &str,
) -> Result<PlaylistPage, SpotifyError> {
    let gql_uri = gql_playlist_uri(uri).to_string();
    let limit = 500u64;
    let request = |offset: u64| {
        let pf = pf.clone();
        let gql_uri = gql_uri.clone();
        async move {
            pf.web(
                "fetchPlaylist",
                serde_json::json!({
                    "uri": gql_uri,
                    "offset": offset,
                    "limit": limit,
                    "enableWatchFeedEntrypoint": true,
                    "includeEpisodeContentRatingsV2": false
                }),
            )
            .await
        }
    };
    let v = request(0).await?;
    let pl = v
        .pointer("/data/playlistV2")
        .filter(|p| p.get("__typename").and_then(|t| t.as_str()) == Some("Playlist"))
        .ok_or_else(|| SpotifyError::Status {
            status: 200,
            body: "fetchPlaylist returned no playable playlist".into(),
        })?;
    let mut page = graphql_playlist_meta(pl, uri);
    let raw_count = parse_graphql_playlist_page(pl, &mut page);
    let total = pl
        .pointer("/content/totalCount")
        .and_then(|x| x.as_u64())
        .unwrap_or(raw_count as u64);
    // The first page tells how many there are; the remaining pages are fetched
    // together instead of one after another.
    let mut offsets = Vec::new();
    let mut offset = raw_count as u64;
    while raw_count > 0 && offset < total && offset < 100_000 {
        offsets.push(offset);
        offset += limit;
    }
    if !offsets.is_empty() {
        let mut handles = Vec::new();
        for off in offsets {
            let pf2 = pf.clone();
            let g2 = gql_uri.clone();
            handles.push(tokio::spawn(async move {
                let v = pf2
                    .web(
                        "fetchPlaylist",
                        serde_json::json!({
                            "uri": g2,
                            "offset": off,
                            "limit": limit,
                            "enableWatchFeedEntrypoint": true,
                            "includeEpisodeContentRatingsV2": false
                        }),
                    )
                    .await?;
                let pl = v
                    .pointer("/data/playlistV2")
                    .filter(|p| p.get("__typename").and_then(|t| t.as_str()) == Some("Playlist"))
                    .ok_or_else(|| SpotifyError::Status {
                        status: 200,
                        body: "fetchPlaylist returned no playable playlist".into(),
                    })?;
                let mut part = PlaylistPage::default();
                parse_graphql_playlist_page(pl, &mut part);
                Ok::<_, SpotifyError>(part)
            }));
        }
        for h in handles {
            let part = h
                .await
                .map_err(|e| SpotifyError::Io(std::io::Error::other(e.to_string())))??;
            page.uids.extend(part.uids);
            page.added_by.extend(part.added_by);
            page.tracks.extend(part.tracks);
        }
    }
    let total = page.total_tracks.max(total);
    page.total_tracks = total.max(page.tracks.len() as u64);
    page.total_ms = page.tracks.iter().map(|t| t.duration_ms).sum();
    if page.art.sources.is_empty() {
        if let Some(first) = page.tracks.iter().find(|t| !t.art.sources.is_empty()) {
            page.art = first.art.clone();
        }
    }
    Ok(page)
}

/// Offsets count even the rows Spotify can't play in this market. An incomplete
/// reply must not turn a good copy of Liked Songs into an empty or shorter one.
fn library_tracks_batch(v: &Value, offset: u64, tracks: &mut Vec<Track>) -> Result<(u64, u64), SpotifyError> {
    let incomplete = || SpotifyError::Status {
        status: 200,
        body: "fetchLibraryTracks returned an incomplete tracks page".into(),
    };
    let page = v.pointer("/data/me/library/tracks").ok_or_else(incomplete)?;
    let total = page.get("totalCount").and_then(Value::as_u64).ok_or_else(incomplete)?;
    let items = page.get("items").and_then(Value::as_array).ok_or_else(incomplete)?;
    let next = offset + items.len() as u64;
    if next > total || (items.is_empty() && offset < total) {
        return Err(incomplete());
    }
    for it in items {
        let data = it.pointer("/track/data").ok_or_else(incomplete)?;
        if data.get("__typename").and_then(Value::as_str).ok_or_else(incomplete)? != "Track" {
            continue;
        }
        let fallback = it.pointer("/track/_uri").and_then(Value::as_str).unwrap_or("");
        let mut track = parse_track(data, fallback);
        if track.uri.is_empty() {
            return Err(incomplete());
        }
        track.added_at = parse_added_at(it);
        tracks.push(track);
    }
    Ok((next, total))
}

fn same_likes(previous: &PlaylistPage, first: &PlaylistPage, next: u64) -> bool {
    previous.total_tracks == first.total_tracks
        && (next < first.total_tracks || previous.tracks.len() == first.tracks.len())
        && previous.tracks.len() >= first.tracks.len()
        && first.tracks.iter().zip(&previous.tracks).all(|(a, b)| a.uri == b.uri && a.added_at == b.added_at)
}

/// When revisiting a collection, check only the newest rows and the total first.
/// A like and an unlike on another device can leave the total unchanged.
async fn fetch_graphql_library_tracks(pf: &Pathfinder, previous: Option<&PlaylistPage>) -> Result<Option<PlaylistPage>, SpotifyError> {
    let first_limit = if previous.is_some() { 8 } else { 500 };
    let v = pf
        .web(
            "fetchLibraryTracks",
            serde_json::json!({ "offset": 0, "limit": first_limit }),
        )
        .await?;
    let mut page = PlaylistPage { uri: COLLECTION_TRACKS_URI.into(), ..Default::default() };
    let (next, total) = library_tracks_batch(&v, 0, &mut page.tracks)?;
    page.total_tracks = total;
    if previous.is_some_and(|p| same_likes(p, &page, next)) {
        return Ok(None);
    }
    let mut offsets = Vec::new();
    let mut offset = next;
    while offset < total && offset < 100_000 {
        offsets.push(offset);
        offset += 500;
    }
    if !offsets.is_empty() {
        let mut handles = Vec::new();
        for off in offsets {
            let pf2 = pf.clone();
            handles.push(tokio::spawn(async move {
                let v = pf2
                    .web(
                        "fetchLibraryTracks",
                        serde_json::json!({ "offset": off, "limit": 500 }),
                    )
                    .await?;
                let mut part = Vec::new();
                let (next, total2) = library_tracks_batch(&v, off, &mut part)?;
                Ok::<_, SpotifyError>((part, next, total2))
            }));
        }
        for h in handles {
            let (part, _next, total2) = h
                .await
                .map_err(|e| SpotifyError::Io(std::io::Error::other(e.to_string())))??;
            if total2 != total {
                return Err(SpotifyError::Status { status: 200, body: "Liked Songs changed while paging".into() });
            }
            page.tracks.extend(part);
        }
    }
    page.total_ms = page.tracks.iter().map(|t| t.duration_ms).sum();
    Ok(Some(page))
}

/// Returns no replacement if the collection still matches. Keep the header
/// already on screen and leave the offline download alone, even on failure.
pub async fn refresh_liked_songs(pf: &Pathfinder, previous: &PlaylistPage) -> Result<Option<PlaylistPage>, SpotifyError> {
    let Some(mut page) = fetch_graphql_library_tracks(pf, Some(previous)).await? else { return Ok(None) };
    page.title = previous.title.clone();
    page.description = previous.description.clone();
    page.owner = previous.owner.clone();
    page.owner_id = previous.owner_id.clone();
    page.art = previous.art.clone();
    page.color = previous.color;
    Ok(Some(page))
}

/// Loads playlist metadata + items in one paginated web-player GraphQL query
/// (`fetchPlaylist`), falling back to the spclient playlist + per-track
/// `getTrack` path if GraphQL is unavailable.
pub async fn load_playlist(
    sp: &SpClient,
    api: &ApiClient,
    uri: &str,
) -> Result<PlaylistPage, SpotifyError> {
    load_playlist_for(sp, api, uri, None).await
}

/// Loads the signed-in user's Liked Songs (server-side collection) with full
/// track metadata. The returned page keeps [`COLLECTION_TRACKS_URI`] as `uri`.
pub async fn load_liked_songs_for(
    sp: &SpClient,
    api: &ApiClient,
    viewer: Option<&str>,
) -> Result<PlaylistPage, SpotifyError> {
    let pf = Pathfinder::new(api.clone());
    let (tracks_res, meta_res) = tokio::join!(
        fetch_graphql_library_tracks(&pf, None), sp.playlist_v2_json(LIKED_SONGS_PLAYLIST_ID)
    );
    if let Ok(Some(tracks)) = tracks_res {
        // The playlist header may still report yesterday's count, or be unavailable.
        let mut page = parse_playlist_page(&meta_res.unwrap_or(Value::Null), COLLECTION_TRACKS_URI);
        page.tracks = tracks.tracks;
        page.total_ms = tracks.total_ms;
        page.total_tracks = tracks.total_tracks;
        normalize_playlist_owner(&mut page, viewer);
        return Ok(page);
    }
    load_playlist_for(sp, api, COLLECTION_TRACKS_URI, viewer).await
}

/// Like [`load_playlist`], but maps the owner field to `"You"` when it matches
/// the viewer's username (and to `"Unknown"` when the metadata has no owner).
pub async fn load_playlist_for(
    sp: &SpClient,
    api: &ApiClient,
    uri: &str,
    viewer: Option<&str>,
) -> Result<PlaylistPage, SpotifyError> {
    let pf = Pathfinder::new(api.clone());
    if let Ok(mut page) = fetch_graphql_playlist_page(&pf, uri).await {
        normalize_playlist_owner(&mut page, viewer);
        return Ok(page);
    }
    let id = playlist_id_from_uri(uri);
    let v = sp.playlist_v2_json(id).await?;
    let mut page = parse_playlist_page(&v, uri);
    normalize_playlist_owner(&mut page, viewer);
    let items: Vec<(&str, &str)> = v
        .pointer("/contents/items")
        .and_then(|i| i.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let uri = item.get("uri").and_then(|u| u.as_str())?;
                    if !uri.starts_with("spotify:track:") {
                        return None;
                    }
                    let by = item
                        .pointer("/attributes/addedBy")
                        .and_then(|u| u.as_str())
                        .unwrap_or("");
                    Some((uri, by))
                })
                .collect()
        })
        .unwrap_or_default();
    let uris: Vec<String> = items.iter().map(|(u, _)| u.to_string()).collect();
    page.added_by = items
        .iter()
        .map(|(_, by)| {
            if by.is_empty() {
                PlaylistMember::default()
            } else {
                PlaylistMember {
                    name: (*by).to_string(),
                    username: (*by).to_string(),
                }
            }
        })
        .collect();
    page.tracks = fetch_tracks_concurrent(api, &uris).await;
    page.total_ms = page.tracks.iter().map(|t| t.duration_ms).sum();
    page.total_tracks = page.total_tracks.max(page.tracks.len() as u64);
    if page.art.sources.is_empty() {
        if let Some(first) = page.tracks.iter().find(|t| !t.art.sources.is_empty()) {
            page.art = first.art.clone();
        }
    }
    Ok(page)
}

/// Loads the user's rootlist and metadata for each saved playlist.
pub async fn load_library(
    api: &ApiClient,
    username: Option<String>,
) -> Result<Vec<PlaylistSummary>, SpotifyError> {
    let username = username.unwrap_or_default();
    if username.is_empty() {
        return Err(SpotifyError::Status {
            status: 0,
            body: "no username for library (use a DPoP session or store profile)".into(),
        });
    }
    let sp = SpClient::new(api.clone());
    let root = sp.rootlist_v2_json(&username).await?;
    let uris: Vec<String> = root
        .pointer("/contents/items")
        .and_then(|i| i.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|it| it.get("uri").and_then(|u| u.as_str()))
                .filter(|u| u.starts_with("spotify:playlist:"))
                .map(|u| u.to_string())
                .collect()
        })
        .unwrap_or_default();
    let mut out: Vec<PlaylistSummary> = Vec::new();
    for chunk in uris.chunks(12) {
        let mut handles = Vec::new();
        for (i, u) in chunk.iter().enumerate() {
            let api2 = api.clone();
            let uri2 = u.clone();
            let viewer = username.clone();
            handles.push(tokio::spawn(async move {
                let id = uri2
                    .strip_prefix("spotify:playlist:")
                    .unwrap_or(&uri2)
                    .to_string();
                let sp2 = SpClient::new(api2.clone());
                let res = match sp2.playlist_v2_json(&id).await {
                    Ok(v) => {
                        let mut summary = parse_playlist_summary(&v, &uri2);
                        if summary.owner.is_empty()
                            || summary.owner.eq_ignore_ascii_case(&viewer)
                        {
                            summary.owner = "You".to_string();
                        }
                        if summary.art.sources.is_empty() {
                            let first_uri = v
                                .pointer("/contents/items")
                                .and_then(|it| it.as_array())
                                .and_then(|items| {
                                    items.iter().find_map(|it| {
                                        let u = it.get("uri").and_then(|u| u.as_str())?;
                                        if u.starts_with("spotify:track:") {
                                            Some(u.to_string())
                                        } else {
                                            None
                                        }
                                    })
                                });
                            if let Some(track_uri) = first_uri {
                                let pf = Pathfinder::new(api2);
                                if let Ok(tv) = pf.get_track(&track_uri).await {
                                    let t = tv.pointer("/data/trackUnion").unwrap_or(&tv);
                                    let track = parse_track(t, &track_uri);
                                    summary.art = track.art;
                                }
                            }
                        }
                        Some(summary)
                    }
                    Err(_) => None,
                };
                (i, res)
            }));
        }
        let mut chunk_out: Vec<Option<PlaylistSummary>> = vec![None; chunk.len()];
        for h in handles {
            if let Ok((i, res)) = h.await {
                if i < chunk_out.len() {
                    chunk_out[i] = res;
                }
            }
        }
        out.extend(chunk_out.into_iter().flatten());
    }
    Ok(out)
}

/// Account library overview for a signed-in user: the server-side Liked Songs
/// summary plus all playlists from the account's rootlist.
#[derive(Clone, Debug, Default)]
pub struct AccountLibrary {
    pub liked_songs: PlaylistSummary,
    pub playlists: Vec<PlaylistSummary>,
}

/// Fetches the Liked Songs summary and the account playlist list. Reading the
/// library needs only a normal desktop/device bearer token and works for free
/// accounts.
pub async fn load_account_library(
    api: &ApiClient,
    username: &str,
) -> Result<AccountLibrary, SpotifyError> {
    if username.is_empty() {
        return Err(SpotifyError::Status {
            status: 0,
            body: "no username for library (use a DPoP session or store profile)".into(),
        });
    }
    let sp = SpClient::new(api.clone());
    let liked_fut = async {
        let v = sp.playlist_v2_json(LIKED_SONGS_PLAYLIST_ID).await?;
        let mut summary = parse_playlist_summary(&v, LIKED_SONGS_URI);
        if summary.owner.is_empty() || summary.owner.eq_ignore_ascii_case(username) {
            summary.owner = "You".to_string();
        }
        Ok::<PlaylistSummary, SpotifyError>(summary)
    };
    let playlists_fut = load_library(api, Some(username.to_string()));
    let (liked_songs, playlists) = tokio::join!(liked_fut, playlists_fut);
    Ok(AccountLibrary {
        liked_songs: liked_songs?,
        playlists: playlists?,
    })
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LibraryKind {
    #[default]
    Other,
    LikedSongs,
    YourEpisodes,
    Playlist,
    Artist,
    Album,
    Show,
    Audiobook,
    Episode,
    Folder,
}

#[derive(Clone, Debug, Default)]
pub struct LibraryItem {
    pub uri: String,
    pub kind: LibraryKind,
    pub name: String,
    pub subtitle: String,
    pub art: ImageSet,
    pub color: Option<u32>,
    pub pinned: bool,
    pub count: Option<u64>,
    /// When it was saved and last played, in ISO 8601. Empty when Spotify does not tell.
    pub added_at: String,
    pub played_at: String,
    /// When an album came out, if Spotify tells.
    pub year: Option<u32>,
}

#[derive(Clone, Debug, Default)]
pub struct LibraryV3 {
    pub items: Vec<LibraryItem>,
    pub total_count: u64,
}

fn library_owner(v: Option<&Value>, viewer: Option<&str>) -> String {
    let (name, id) = owner_names(v);
    if viewer.is_some_and(|viewer| !id.is_empty() && viewer.eq_ignore_ascii_case(&id)) {
        "You".into()
    } else {
        name
    }
}

/// Parses one page of the web-player `libraryV3` query: Liked Songs, Your
/// Episodes, playlists, artists, albums, shows and folders.
pub fn parse_library_v3_page(v: &Value, viewer: Option<&str>) -> LibraryV3 {
    let lib = v.pointer("/data/me/libraryV3").unwrap_or(&Value::Null);
    let total_count = lib.get("totalCount").and_then(|x| x.as_u64()).unwrap_or(0);
    let mut items = Vec::new();
    let raw_items = lib
        .get("items")
        .and_then(|x| x.as_array())
        .map(|a| a.as_slice())
        .unwrap_or(&[]);
    for it in raw_items {
        let wrapper = it.get("item").unwrap_or(&Value::Null);
        let data = wrapper.get("data").unwrap_or(&Value::Null);
        let typename = data.get("__typename").and_then(|t| t.as_str()).unwrap_or("");
        if typename == "NotFound" || typename.is_empty() {
            continue;
        }
        let uri = wrapper
            .get("_uri")
            .and_then(|x| x.as_str())
            .or_else(|| data.get("uri").and_then(|x| x.as_str()))
            .unwrap_or("")
            .to_string();
        if uri.is_empty() {
            continue;
        }
        let pinned = it.get("pinned").and_then(|x| x.as_bool()).unwrap_or(false);
        let stamp = |at: &str| it.pointer(at).and_then(|x| x.as_str()).unwrap_or("").to_string();
        let mut entry = LibraryItem {
            uri: uri.clone(),
            pinned,
            added_at: stamp("/addedAt/isoString"),
            played_at: stamp("/playedAt/isoString"),
            ..Default::default()
        };
        match typename {
            "PseudoPlaylist" => {
                entry.name = data
                    .get("name")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string();
                entry.count = data.get("count").and_then(|x| x.as_u64());
                if let Some(image) = data.get("image") {
                    entry.art = image_set_from_sources(image);
                    entry.color = deep_color(image);
                }
                entry.kind = if uri.contains("episode") {
                    LibraryKind::YourEpisodes
                } else {
                    LibraryKind::LikedSongs
                };
            }
            "Playlist" => {
                entry.kind = LibraryKind::Playlist;
                entry.name = data
                    .get("name")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string();
                entry.subtitle = library_owner(data.get("ownerV2").and_then(|o| o.get("data")), viewer);
                if let Some(images) = data.get("images") {
                    entry.art = image_set_from_images(images);
                    entry.color = deep_color(images);
                }
            }
            "Artist" => {
                entry.kind = LibraryKind::Artist;
                entry.name = data
                    .pointer("/profile/name")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string();
                entry.subtitle = "Artist".into();
                if let Some(vis) = data.get("visuals") {
                    entry.art = image_set_from_sources(vis.get("avatarImage").unwrap_or(&Value::Null));
                    entry.color = deep_color(vis);
                }
            }
            "Album" => {
                entry.kind = LibraryKind::Album;
                entry.name = data
                    .get("name")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string();
                let artists = data
                    .get("artists")
                    .and_then(|a| a.get("items"))
                    .and_then(|i| i.as_array())
                    .map(|a| parse_artists_from_array(a))
                    .unwrap_or_default();
                entry.subtitle = artists
                    .iter()
                    .map(|a| a.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                if let Some(cover) = data.get("coverArt") {
                    entry.art = image_set_from_sources(cover);
                    entry.color = deep_color(cover);
                }
                entry.year = data
                    .pointer("/date/year")
                    .and_then(|y| y.as_u64())
                    .and_then(|y| u32::try_from(y).ok())
                    .or_else(|| {
                        data.pointer("/date/isoString")
                            .and_then(|s| s.as_str())
                            .and_then(|s| s.get(..4))
                            .and_then(|s| s.parse().ok())
                    });
            }
            "Folder" => {
                entry.kind = LibraryKind::Folder;
                entry.name = data
                    .get("name")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string();
                entry.count = data.get("playlistCount").and_then(|x| x.as_u64());
            }
            other => {
                entry.kind = match other {
                    "Show" | "Podcast" => LibraryKind::Show,
                    "Audiobook" => LibraryKind::Audiobook,
                    "Episode" => LibraryKind::Episode,
                    _ => LibraryKind::Other,
                };
                entry.name = data
                    .get("name")
                    .or_else(|| data.pointer("/profile/name"))
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string();
                entry.subtitle = data
                    .pointer("/publisher/name")
                    .or_else(|| data.pointer("/authorsV2/0/name"))
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string();
                let art_val = data
                    .get("coverArt")
                    .or_else(|| data.pointer("/visuals/avatarImage"))
                    .or_else(|| data.get("image"))
                    .unwrap_or(&Value::Null);
                entry.art = if !art_val.is_null() {
                    image_set_from_sources(art_val)
                } else if let Some(images) = data.get("images") {
                    image_set_from_images(images)
                } else {
                    ImageSet::default()
                };
                entry.color = deep_color(art_val).or_else(|| deep_color(data));
            }
        }
        items.push(entry);
    }
    LibraryV3 { items, total_count }
}

/// Loads the complete account library through web-player GraphQL `libraryV3`
/// (paginated). Returns Liked Songs / Your Episodes / playlists / artists /
/// albums / shows / folders in the account's own ordering.
pub async fn load_library_v3(
    pf: &Pathfinder,
    viewer: Option<&str>,
) -> Result<LibraryV3, SpotifyError> {
    load_library_folder(pf, viewer, None).await
}

/// Read a folder with the same paging and owner normalization as the root.
pub async fn load_library_folder(
    pf: &Pathfinder,
    viewer: Option<&str>,
    folder: Option<&str>,
) -> Result<LibraryV3, SpotifyError> {
    let limit = 100u64;
    let mut offset = 0u64;
    let mut out = LibraryV3::default();
    loop {
        let v = pf
            .web(
                "libraryV3",
                serde_json::json!({
                    "filters": null,
                    "order": null,
                    "textFilter": null,
                    "features": ["LIKED_SONGS", "YOUR_EPISODES_V2", "PRERELEASES", "PRERELEASES_V2", "EVENTS"],
                    "limit": limit,
                    "offset": offset,
                    "flatten": false,
                    "expandedFolders": null,
                    "folderUri": folder,
                    "includeFoldersWhenFlattening": true
                }),
            )
            .await?;
        let lib = v.pointer("/data/me/libraryV3").unwrap_or(&Value::Null);
        let raw_items = lib
            .get("items")
            .and_then(|x| x.as_array())
            .map(|a| a.len())
            .unwrap_or(0);
        let page = parse_library_v3_page(&v, viewer);
        out.total_count = page.total_count.max(out.total_count);
        out.items.extend(page.items);
        offset += raw_items as u64;
        if raw_items == 0 || offset >= out.total_count || offset >= 100_000 {
            break;
        }
    }
    Ok(out)
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RecentItem {
    pub uri: String,
    pub kind: EntityKind,
    pub title: String,
    pub subtitle: String,
    pub art: ImageSet,
    pub color: Option<u32>,
    pub added_at: String,
    /// Of a song, with their pages.
    #[serde(default)]
    pub artists: Vec<ArtistRef>,
}

#[derive(Clone, Debug, Default)]
pub struct RecentsPage {
    pub items: Vec<RecentItem>,
    pub total_count: u64,
    pub next_offset: Option<u64>,
}

/// Loads recently played entities through the web-player `recents` query
/// (`spotify:list:recents:page`).
pub async fn load_recents(
    pf: &Pathfinder,
    offset: u64,
    limit: u64,
) -> Result<RecentsPage, SpotifyError> {
    let v = pf
        .web(
            "recents",
            serde_json::json!({
                "uris": ["spotify:list:recents:page"],
                "offset": offset,
                "limit": limit.max(1)
            }),
        )
        .await?;
    let lst = v
        .pointer("/data/lists/0")
        .ok_or_else(|| SpotifyError::Status {
            status: 200,
            body: "recents returned no list".into(),
        })?;
    let raw = lst
        .pointer("/items/items")
        .and_then(|x| x.as_array())
        .map(|a| a.as_slice())
        .unwrap_or(&[]);
    let mut items = Vec::new();
    for it in raw {
        let Some(ent) = it.get("entity") else { continue };
        let data = ent.get("data").unwrap_or(&Value::Null);
        let uri = ent
            .get("_uri")
            .and_then(|u| u.as_str())
            .or_else(|| data.get("uri").and_then(|u| u.as_str()))
            .unwrap_or("")
            .to_string();
        if uri.is_empty() {
            continue;
        }
        let etype = data
            .pointer("/entityTypeTrait/type")
            .and_then(|x| x.as_str())
            .unwrap_or("");
        let kind = match etype {
            "ENTITY_TYPE_TRACK" => EntityKind::Track,
            "ENTITY_TYPE_ALBUM" => EntityKind::Album,
            "ENTITY_TYPE_ARTIST" => EntityKind::Artist,
            "ENTITY_TYPE_PLAYLIST" => EntityKind::Playlist,
            _ => EntityKind::Other,
        };
        let ident = data.get("identityTrait").unwrap_or(&Value::Null);
        let title = ident
            .get("name")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string();
        let subtitle = ident
            .pointer("/contributors/items")
            .and_then(|x| x.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|c| c.get("name").and_then(|n| n.as_str()))
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_default();
        let artists = ident.pointer("/contributors/items").and_then(Value::as_array).into_iter().flatten().filter_map(|c| {
            let part = |key: &str| c.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned);
            Some(ArtistRef { uri: part("uri").filter(|u| u.starts_with("spotify:artist:"))?, name: part("name")? })
        });
        let artists = if kind == EntityKind::Track { artists.collect() } else { Vec::new() };
        let square = data
            .pointer("/visualIdentityTrait/squareCoverImage/image/data")
            .unwrap_or(&Value::Null);
        let art = image_set_from_sources(square);
        let color = deep_color(data);
        let added_at = it
            .get("addedAt")
            .and_then(|d| {
                let day = d.get("day")?.as_u64()?;
                let month = d.get("month")?.as_u64()?;
                let year = d.get("year")?.as_u64()?;
                Some(format!("{year:04}-{month:02}-{day:02}"))
            })
            .unwrap_or_default();
        items.push(RecentItem {
            uri,
            kind,
            title,
            subtitle,
            art,
            color,
            added_at,
            artists,
        });
    }
    let total_count = lst
        .pointer("/items/totalCount")
        .and_then(|x| x.as_u64())
        .unwrap_or(0);
    let next_offset = lst
        .pointer("/items/pagingInfo/nextOffset")
        .and_then(|x| x.as_u64());
    Ok(RecentsPage {
        items,
        total_count,
        next_offset,
    })
}

fn proto_string(fields: &[Field<'_>], num: u32) -> String {
    first_bytes(fields, num)
        .map(|b| String::from_utf8_lossy(b).to_string())
        .unwrap_or_default()
}

/// Turns Spotify's image URIs (`spotify:image:<id>`, `spotify:mosaic:<ids>`) into CDN URLs.
pub fn image_url(url: &str) -> String {
    if let Some(id) = url.strip_prefix("spotify:image:") {
        return format!("https://i.scdn.co/image/{id}");
    }
    if let Some(parts) = url.strip_prefix("spotify:mosaic:") {
        let joined: String = parts.split(':').collect();
        return format!("https://mosaic.scdn.co/300/{joined}");
    }
    url.to_string()
}

fn card_from_url(uri: String, title: String, subtitle: String, url: &str, round: bool) -> Card {
    let art = if url.is_empty() {
        ImageSet::default()
    } else {
        ImageSet {
            sources: vec![ImageSource {
                url: image_url(url),
                width: Some(640),
                height: Some(640),
            }],
        }
    };
    let artist = uri.starts_with("spotify:artist:");
    Card {
        uri,
        kind: if artist {
            EntityKind::Artist
        } else {
            EntityKind::Other
        },
        title,
        subtitle,
        art,
        color: None,
        round,
        track: None,
    }
}

fn parse_profile_person(bytes: &[u8]) -> Option<Card> {
    let fields = parse_fields(bytes).ok()?;
    let uri = proto_string(&fields, 1);
    if uri.is_empty() {
        return None;
    }
    let name = proto_string(&fields, 2);
    let url = proto_string(&fields, 3);
    let artist = uri.starts_with("spotify:artist:");
    Some(card_from_url(
        uri,
        if name.is_empty() { "Unknown".into() } else { name },
        if artist { "Artist".into() } else { "Profile".into() },
        &url,
        true,
    ))
}

fn parse_profile_playlist(bytes: &[u8]) -> Option<Card> {
    let fields = parse_fields(bytes).ok()?;
    let uri = proto_string(&fields, 1);
    if uri.is_empty() {
        return None;
    }
    let name = proto_string(&fields, 2);
    let url = proto_string(&fields, 3);
    let owner = proto_string(&fields, 5);
    // Everything on the page is by the same person, so Spotify shows who listens instead.
    let subtitle = match first_varint(&fields, 4) {
        Some(followers) if followers > 0 => format!("{followers} followers"),
        _ if owner.is_empty() => "Playlist".into(),
        _ => owner,
    };
    let mut card = card_from_url(
        uri,
        if name.is_empty() { "Playlist".into() } else { name },
        subtitle,
        &url,
        false,
    );
    card.kind = EntityKind::Playlist;
    Some(card)
}

pub fn parse_profile_people(bytes: &[u8]) -> Vec<Card> {
    let Ok(fields) = parse_fields(bytes) else {
        return Vec::new();
    };
    fields
        .iter()
        .filter(|f| f.num == 1 && f.wire == 2)
        .filter_map(|f| parse_profile_person(f.bytes))
        .collect()
}

/// Parses `/user-profile-view/v3/profile/{username}` protobuf.
pub fn parse_profile_view(bytes: &[u8]) -> Result<UserProfileView, SpotifyError> {
    let fields = parse_fields(bytes)?;
    let uri = proto_string(&fields, 1);
    let mut view = UserProfileView {
        username: uri.strip_prefix("spotify:user:").unwrap_or("").to_string(),
        uri,
        display_name: proto_string(&fields, 2),
        image: {
            let url = proto_string(&fields, 3);
            if url.is_empty() {
                ImageSet::default()
            } else {
                ImageSet {
                    sources: vec![ImageSource {
                        url: image_url(&url),
                        width: Some(640),
                        height: Some(640),
                    }],
                }
            }
        },
        color: first_varint(&fields, 16)
            .filter(|c| *c != 0)
            .map(|c| (c & 0xFF_FFFF) as u32),
        followers: first_varint(&fields, 4).unwrap_or(0),
        following: first_varint(&fields, 5).unwrap_or(0),
        is_following: first_varint(&fields, 6).unwrap_or(0) != 0,
        is_current_user: first_varint(&fields, 10).unwrap_or(0) != 0,
        is_verified: first_varint(&fields, 11).unwrap_or(0) != 0,
        allow_follows: first_varint(&fields, 23).unwrap_or(0) != 0,
        show_follows: first_varint(&fields, 24).unwrap_or(0) != 0,
        pronouns: proto_string(&fields, 25),
        location: proto_string(&fields, 26),
        bio: proto_string(&fields, 27),
        edit_profile_disabled: first_varint(&fields, 12).unwrap_or(0) != 0,
        edit_name_disabled: first_varint(&fields, 29).unwrap_or(0) != 0,
        edit_image_disabled: first_varint(&fields, 30).unwrap_or(0) != 0,
        ..Default::default()
    };
    for f in &fields {
        if f.wire != 2 {
            continue;
        }
        match f.num {
            7 => {
                if let Some(c) = parse_profile_person(f.bytes) {
                    view.recent_artists.push(c);
                }
            }
            8 => {
                if let Some(c) = parse_profile_playlist(f.bytes) {
                    view.public_playlists.push(c);
                }
            }
            _ => {}
        }
    }
    view.total_public_playlists = first_varint(&fields, 9)
        .unwrap_or(view.public_playlists.len() as u64)
        .max(view.public_playlists.len() as u64);
    Ok(view)
}

/// Parses the top artists of `userTopContent` (affinity, short term).
pub fn parse_top_artists(v: &Value) -> Vec<Card> {
    let Some(items) = v
        .pointer("/data/me/profile/topArtists/items")
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let a = item.get("data").unwrap_or(item);
            if a.get("__typename").and_then(Value::as_str) != Some("Artist") {
                return None;
            }
            let uri = a.get("uri").and_then(Value::as_str)?.to_string();
            let title = a
                .pointer("/profile/name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let mut art = a
                .pointer("/visuals/avatarImage")
                .map(image_set_from_sources)
                .unwrap_or_default();
            for source in &mut art.sources {
                source.url = image_url(&source.url);
            }
            Some(Card {
                uri,
                kind: EntityKind::Artist,
                title: if title.is_empty() {
                    "Unknown artist".into()
                } else {
                    title
                },
                subtitle: "Artist".into(),
                art,
                color: None,
                round: true,
                track: None,
            })
        })
        .collect()
}

/// Loads the listener's most played artists of the last month for the profile page.
pub async fn load_user_top_artists(
    pf: &Pathfinder,
    limit: u64,
) -> Result<Vec<Card>, SpotifyError> {
    let v = pf
        .web(
            "userTopContent",
            serde_json::json!({
                "includeTopArtists": true,
                "topArtistsInput": {
                    "offset": 0,
                    "limit": limit,
                    "sortBy": "AFFINITY",
                    "timeRange": "SHORT_TERM"
                },
                "includeTopTracks": false,
                "topTracksInput": {
                    "offset": 0,
                    "limit": 0,
                    "sortBy": "AFFINITY",
                    "timeRange": "SHORT_TERM"
                }
            }),
        )
        .await?;
    Ok(parse_top_artists(&v))
}

/// Loads a public Spotify profile (header, public playlists, followers and
/// following shelves) via spclient `/user-profile-view/v3`.
pub async fn load_user_profile(
    sp: &crate::SpClient,
    user_uri_or_name: &str,
) -> Result<UserProfileView, SpotifyError> {
    let username = user_uri_or_name
        .strip_prefix("spotify:user:")
        .unwrap_or(user_uri_or_name);
    let (view, followers, following) = tokio::join!(
        sp.profile_view_proto(username, 12, 12, 0),
        sp.profile_followers_proto(username),
        sp.profile_following_proto(username)
    );
    let mut view = parse_profile_view(&view?)?;
    if view.username.is_empty() {
        view.username = username.to_string();
    }
    if view.uri.is_empty() {
        view.uri = format!("spotify:user:{username}");
    }
    view.followers_list = followers
        .map(|b| parse_profile_people(&b))
        .unwrap_or_default();
    view.following_list = following
        .map(|b| parse_profile_people(&b))
        .unwrap_or_default();
    Ok(view)
}

pub fn parse_recent_search_item(wrapper: &Value) -> Option<RecentItem> {
    let w = wrapper.get("item").unwrap_or(wrapper);
    let mut entity = w
        .get("data")
        .filter(|d| d.get("__typename").is_some())
        .unwrap_or(w);
    for _ in 0..2 {
        let name = entity.get("__typename").and_then(Value::as_str).unwrap_or("");
        if name.ends_with("ResponseWrapper") {
            if let Some(inner) = entity
                .get("data")
                .filter(|d| d.get("__typename").is_some())
            {
                entity = inner;
                continue;
            }
        }
        break;
    }
    let typename = entity.get("__typename").and_then(Value::as_str).unwrap_or("");
    if typename == "NotFound" {
        return None;
    }
    let card = parse_card(entity)?;
    if card.uri.is_empty() {
        return None;
    }
    let detail = match typename {
        "Playlist" | "Album" | "Track" => card.subtitle.clone(),
        "User" => entity
            .get("username")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        "Podcast" | "Show" => entity
            .pointer("/publisher/name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        "Audiobook" => entity
            .pointer("/authorsV2/0/name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        "Episode" | "Chapter" => entity
            .pointer("/podcastV2/data/name")
            .or_else(|| entity.pointer("/audiobookV2/data/name"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        _ => String::new(),
    };
    let label = match typename {
        "Playlist" => "Playlist",
        "Track" => "Track",
        "Album" => "Album",
        "Artist" => "Artist",
        "User" => "Profile",
        "Podcast" | "Show" => "Podcast",
        "Audiobook" => "Audiobook",
        "Episode" | "Chapter" => "Episode",
        "Author" | "AuthorV2" => "Author",
        "Genre" => "Genre",
        _ => "Item",
    };
    let subtitle = if detail.is_empty() {
        label.to_string()
    } else {
        format!("{label} · {detail}")
    };
    Some(RecentItem {
        uri: card.uri,
        kind: card.kind,
        title: card.title,
        subtitle,
        art: card.art,
        color: card.color,
        added_at: String::new(),
        artists: Vec::new(),
    })
}

/// What Spotify offers while a search is typed.
#[derive(Clone, Debug, Default)]
pub struct Suggestions {
    pub query: String,
    /// Searches that begin like this one.
    pub words: Vec<String>,
    /// What can be opened at once, and whether it is explicit.
    pub items: Vec<(RecentItem, bool)>,
}

/// Reads suggestions out of the reply to `searchSuggestions`, or out of that of a whole search, which
/// has the same list on top.
pub fn parse_suggestions(v: &Value, query: &str) -> Suggestions {
    let mut out = Suggestions { query: query.to_string(), ..Default::default() };
    let mut seen = std::collections::HashSet::new();
    let search = v.pointer("/data/searchV2").unwrap_or(&Value::Null);
    let group = |at: &str| search.pointer(at).and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
    // The groups only fill up what the list on top leaves free.
    let all = group("/topResultsV2/itemsV2")
        .iter()
        .chain(group("/topResults/itemsV2"))
        .chain(group("/artists/items").iter().take(2))
        .chain(group("/tracksV2/items").iter().take(5))
        .chain(group("/albumsV2/items").iter().take(2));
    for it in all {
        let item = it.get("item").unwrap_or(it);
        let data = item.get("data").filter(|d| d.is_object()).unwrap_or(item);
        let kind = |v: &Value| v.get("__typename").and_then(Value::as_str).unwrap_or("").to_owned();
        if kind(item).contains("AutoComplete") || kind(data).contains("AutoComplete") {
            let word = ["text", "title", "name"].iter().find_map(|k| data.get(*k).and_then(Value::as_str));
            let word = word.map(|w| w.trim().to_string()).filter(|w| !w.is_empty());
            if let Some(word) = word.filter(|w| seen.insert(w.to_lowercase())) {
                out.words.push(word);
            }
            continue;
        }
        if is_video_track(data) {
            continue;
        }
        if let Some(found) = parse_recent_search_item(it).filter(|i| seen.insert(i.uri.clone())) {
            let explicit = data.pointer("/contentRating/label").and_then(Value::as_str) == Some("EXPLICIT");
            out.items.push((found, explicit));
        }
    }
    out
}

/// Loads suggestions for a search that is being typed. Where Spotify has none, what a whole search
/// finds first takes their place.
pub async fn load_suggestions(pf: &Pathfinder, query: &str) -> Result<Suggestions, SpotifyError> {
    let asked = pf
        .web(
            "searchSuggestions",
            serde_json::json!({
                "query": query,
                "searchTerm": query,
                "offset": 0,
                "limit": 30,
                "numberOfTopResults": 30,
                "includeAuthors": true,
                "includeAlbumPreReleases": false,
                "includeEpisodeContentRatingsV2": false
            }),
        )
        .await;
    let mut found = match asked {
        Ok(v) => parse_suggestions(&v, query),
        // Without a connection the search would fail as well.
        Err(e @ SpotifyError::Http(_)) => return Err(e),
        Err(_) => Suggestions::default(),
    };
    // The search has much more to answer, so it is only asked when there is nothing else.
    if found.items.is_empty() {
        let words = std::mem::take(&mut found.words);
        found = parse_suggestions(&pf.search_desktop(query).await?, query);
        if found.words.is_empty() {
            found.words = words;
        }
    }
    found.words.truncate(4);
    found.items.truncate(9);
    Ok(found)
}

/// Loads Spotify's search history (recently clicked/searched entities) through
/// the web-player `recentSearches` query.
pub async fn load_recent_searches(
    pf: &Pathfinder,
) -> Result<Vec<RecentItem>, SpotifyError> {
    let v = pf
        .web(
            "recentSearches",
            serde_json::json!({
                "limit": 50,
                "includeAuthors": true,
                "includeEpisodeContentRatingsV2": false
            }),
        )
        .await?;
    let raw = v
        .pointer("/data/recentSearches/recentSearchesItems/items")
        .and_then(Value::as_array)
        .map(|a| a.as_slice())
        .unwrap_or(&[]);
    Ok(raw.iter().filter_map(parse_recent_search_item).collect())
}

/// Removes entities from Spotify's search history. Passing no URIs is a no-op.
pub async fn remove_recent_searches(
    pf: &Pathfinder,
    uris: &[String],
) -> Result<(), SpotifyError> {
    if uris.is_empty() {
        return Ok(());
    }
    let v = pf
        .web("removeRecentSearches", serde_json::json!({ "uris": uris }))
        .await?;
    if let Some(err) = v
        .pointer("/data/removeFromRecentSearches")
        .filter(|x| x.get("__typename").and_then(Value::as_str) == Some("GenericError"))
    {
        return Err(SpotifyError::Status {
            status: 200,
            body: err
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("removeRecentSearches failed")
                .into(),
        });
    }
    Ok(())
}

/// Saves an entity to Spotify's search history (used for results opened from
/// Rustify search).
pub async fn save_recent_searches(
    pf: &Pathfinder,
    uris: &[String],
) -> Result<(), SpotifyError> {
    if uris.is_empty() {
        return Ok(());
    }
    let v = pf
        .web("saveRecentSearches", serde_json::json!({ "uris": uris }))
        .await?;
    if let Some(err) = v
        .pointer("/data/saveToRecentSearches")
        .filter(|x| x.get("__typename").and_then(Value::as_str) == Some("GenericError"))
    {
        return Err(SpotifyError::Status {
            status: 200,
            body: err
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("saveRecentSearches failed")
                .into(),
        });
    }
    Ok(())
}

/// Resolves arbitrary track URIs concurrently (used for Liked Songs etc.).
pub async fn load_tracks(api: &ApiClient, uris: &[String]) -> Vec<Track> {
    fetch_tracks_concurrent(api, uris).await
}

/// Resolves the autoplay continuation for `context_uri` after
/// `recent_track_uri`. Playlist-shaped autoplay contexts are resolved in one
/// `fetchPlaylist` query; stations fall back to per-track `getTrack` batches.
pub async fn load_autoplay(
    sp: &SpClient,
    api: &ApiClient,
    context_uri: &str,
    recent_track_uri: &str,
) -> Result<Vec<Track>, SpotifyError> {
    let ctx = sp.autoplay_context(context_uri, recent_track_uri).await?;
    let base = ctx.uri.split('?').next().unwrap_or("");
    let mut resolved: std::collections::HashMap<String, Track> = std::collections::HashMap::new();
    if base.starts_with("spotify:playlist:") {
        let pf = Pathfinder::new(api.clone());
        if let Ok(page) = fetch_graphql_playlist_page(&pf, base).await {
            for t in page.tracks {
                resolved.entry(t.uri.clone()).or_insert(t);
            }
        }
    }
    let missing: Vec<String> = ctx
        .tracks
        .iter()
        .filter(|u| !resolved.contains_key(*u))
        .cloned()
        .collect();
    if !missing.is_empty() {
        for t in load_tracks(api, &missing).await {
            resolved.insert(t.uri.clone(), t);
        }
    }
    let mut out = Vec::with_capacity(ctx.tracks.len());
    for uri in &ctx.tracks {
        if let Some(t) = resolved.remove(uri) {
            if t.playable {
                out.push(t);
            }
        }
    }
    if out.is_empty() {
        return Err(SpotifyError::Status {
            status: 200,
            body: "autoplay context had no playable tracks".into(),
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn genre_has_shelves_and_pages_below() {
        let list = |id: &str| json!({"uri": id, "content": {"__typename": "PlaylistResponseWrapper", "data": {"__typename": "Playlist", "uri": id, "name": id}}});
        let tile = |id: &str| json!({"uri": id, "content": {"__typename": "BrowseSectionContainerWrapper", "data": {"__typename": "BrowseSectionContainer", "data": {"cardRepresentation": {"title": {"transformedLabel": id}, "backgroundColor": {"hex": "#1f1f1f"}, "artwork": null}}}}});
        let section = |title: Value, items: Vec<Value>| json!({"data": {"title": title}, "sectionItems": {"items": items}});
        let (mut page, _) = parse_genre(&json!({"data": {"browse": {
            "header": {"title": {"transformedLabel": "Jazz"}, "color": {"hex": "#DC148C"}},
            "sections": {"items": [
                section(Value::Null, vec![list("spotify:playlist:a")]),
                section(json!({"transformedLabel": "New"}), vec![list("spotify:playlist:b"), json!({"uri": "spotify:page:x", "content": {"__typename": "UnknownType"}})]),
                section(json!({"transformedLabel": "Empty"}), vec![json!({"uri": "spotify:page:y", "content": {"__typename": "UnknownType"}})]),
                section(Value::Null, vec![list("spotify:playlist:c")]),
                section(json!({"transformedLabel": "Browse all"}), vec![tile("spotify:page:p"), tile("spotify:page:p"), tile("spotify:page:q")]),
            ]},
        }}}));
        page.name_shelves();
        assert_eq!((page.title.as_str(), page.color), ("Jazz", Some(0xDC148C)));
        let shelves: Vec<_> = page.sections.iter().filter(|s| s.tiles.is_empty()).map(|s| (s.shelf.title.as_str(), s.shelf.cards.len())).collect();
        assert_eq!(shelves, [("Jazz", 2), ("New", 1)]);
        let below: Vec<_> = page.sections.iter().flat_map(|s| &s.tiles).map(|c| c.uri.as_str()).collect();
        assert_eq!(below, ["spotify:page:p", "spotify:page:q"]);
        assert!(parse_genre(&json!({"data": {"browse": {"__typename": "GenericError"}}})).0.sections.is_empty());
    }
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "Uses a signed-in Spotify session"]
    async fn live_genres() {
        let session = crate::AuthSession::from_default().await.ok().unwrap();
        let pf = Pathfinder::new(ApiClient::from_session(&session));
        let all = load_browse(&pf).await.unwrap();
        let mut bare = Vec::new();
        for c in &all {
            let g = load_genre(&pf, &c.uri).await.unwrap_or_else(|e| panic!("{} {}: {e}", c.title, c.uri));
            println!("{}: {:?}", g.title, g.sections.iter().map(|s| (s.shelf.title.as_str(), s.shelf.cards.len(), s.tiles.len())).collect::<Vec<_>>());
            if g.sections.is_empty() {
                bare.push(&c.title)
            }
        }
        println!("{} pages, with nothing: {bare:?}", all.len());
        assert!(bare.len() * 5 < all.len());
    }
    #[test]
    fn songs_that_nobody_added_have_no_date() {
        let at = |s: &str| parse_added_at(&json!({"addedAt": {"isoString": s}}));
        assert_eq!(at("1970-01-01T00:00:00Z"), "");
        assert_eq!(at("2026-01-02T03:04:05Z"), "2026-01-02T03:04:05Z");
    }

    #[test]
    fn best_url_only_rewrites_known_addresses() {
        let best = |url: &str| ImageSet { sources: vec![ImageSource { url: url.into(), width: None, height: None }] }.best_url();
        let hash = "2c5b24ecfa39523a75c993c4";
        for (listed, wanted) in [
            ("i.scdn.co/image/ab67616d0000b273", "i.scdn.co/image/ab67616d000082c1"),
            ("i.scdn.co/image/ab6761610000f178", "i.scdn.co/image/ab6761610000e5eb"),
            ("image-cdn-ak.spotifycdn.com/image/ab67706c0000da84", "image-cdn-ak.spotifycdn.com/image/ab67706c0000bebb"),
            ("image-cdn-fa.spotifycdn.com/image/ab67706f00000002", "image-cdn-fa.spotifycdn.com/image/ab67706f00000004"),
        ] {
            assert_eq!(best(&format!("https://{listed}{hash}")), Some(format!("https://{wanted}{hash}")));
        }
        for url in [
            format!("https://example.com/image/ab67616d0000b273{hash}"),
            format!("http://i.scdn.co/image/ab67616d0000b273{hash}"),
            format!("https://i.scdn.co/image/ab6765630000ba8a{hash}"),
            format!("https://i.scdn.co/image/ab67616d0000b273{hash}00"),
            format!("https://mosaic.scdn.co/640/ab67616d0000b273{hash}"),
            "https://i.scdn.co/image/ääääääääääääääääääää".into(),
            hash.into(),
        ] {
            assert_eq!(best(&url), None, "{url}");
        }
        assert_eq!(ImageSet::default().best_url(), None);
    }

    #[test]
    fn a_genre_has_shelves_tiles_and_related_ones() {
        let tile = |uri: &str, title: &str| json!({"uri": uri, "content": {"__typename": "BrowseSectionContainerWrapper", "data": {"__typename": "BrowseSectionContainer",
            "data": {"cardRepresentation": {"title": {"transformedLabel": title}, "backgroundColor": {"hex": "#112233"}}}}}});
        let list = json!({"uri": "spotify:playlist:a", "content": {"__typename": "PlaylistResponseWrapper", "data": {"__typename": "Playlist", "uri": "spotify:playlist:a", "name": "A", "description": "What is <b>in</b> it"}}});
        let feature = json!({"uri": "spotify:xlink:c", "content": {"__typename": "BrowseXlinkResponseWrapper", "data": {"__typename": "BrowseClientFeature", "featureUri": "spotify:concerts", "title": {"transformedLabel": "Live Events"}}}});
        let v = json!({"data": {"browse": {"__typename": "BrowseSectionContainer", "header": {"title": {"transformedLabel": "Music"}}, "sections": {"pagingInfo": {"nextOffset": 10}, "items": [
            {"uri": "spotify:section:a", "data": {"__typename": "BrowseGenericSectionData", "title": {"transformedLabel": "Lists"}}, "sectionItems": {"totalCount": 23, "items": [list]}},
            {"uri": "spotify:section:b", "targetLocation": "spotify:page:all", "data": {"__typename": "BrowseGridSectionData", "title": {"transformedLabel": "Browse all"}}, "sectionItems": {"totalCount": 53, "items": [tile("spotify:page:pop", "Pop"), feature]}},
            {"uri": "spotify:section:c", "data": {"__typename": "BrowseRelatedSectionData"}, "sectionItems": {"totalCount": 1, "items": [tile("spotify:page:rock", "Rock")]}},
            {"uri": "spotify:section:d", "data": {"__typename": "BrowseGenericSectionData"}, "sectionItems": {"totalCount": 0, "items": []}}
        ]}}}});
        let (page, next) = parse_genre(&v);
        assert_eq!((page.title.as_str(), next, page.sections.len()), ("Music", Some(10), 3));
        let [lists, all, related] = &page.sections[..] else { panic!("three sections") };
        assert_eq!((lists.shelf.cards[0].subtitle.as_str(), lists.shelf.total, lists.shelf.uri.as_str(), lists.whole), ("What is in it", 23, "spotify:section:a", false));
        assert_eq!((all.tiles.len(), all.tiles[0].color, all.shelf.uri.as_str(), all.whole), (1, 0x112233, "spotify:page:all", true));
        assert!(related.related && related.tiles[0].title == "Rock");
    }
    #[test]
    fn parses_home_sections_and_cards() {
        let v = json!({
            "data": { "home": {
                "greeting": {"transformedLabel": "Good evening"},
                "homeChips": [{"id": "music-chip", "label": {"transformedLabel": "Music"}}],
                "sectionContainer": {"sections": {"items": [
                    {"data": {"__typename": "HomeGenericSectionData", "title": {"transformedLabel": "New releases"}},
                     "sectionItems": {"items": [
                        {"content": {"__typename": "AlbumResponseWrapper", "data": {
                            "__typename": "Album", "uri": "spotify:album:a1", "name": "A",
                            "artists": {"items": [{"uri": "spotify:artist:ar1", "profile": {"name": "Artist"}}]},
                            "coverArt": {"extractedColors": {"colorRaw": {"hex": "#112233"}}, "sources": [{"url": "https://img/a", "width": 300}]}
                        }}},
                        {"content": {"__typename": "PlaylistResponseWrapper", "data": {
                            "__typename": "Playlist", "uri": "spotify:playlist:p1", "name": "P", "description": "d",
                            "images": {"items": [{"extractedColors": {"colorDark": {"hex": "#445566"}}, "sources": [{"url": "https://img/p", "width": 300}]}]},
                            "ownerV2": {"data": {"__typename": "User", "name": "Spotify"}}
                        }}},
                        {"content": {"__typename": "UnknownType", "uri": "spotify:user:@:collection", "data": null}}
                     ]}}
                ]}}
            }}
        });
        let home = parse_home(&v);
        assert_eq!(home.greeting, "Good evening");
        assert_eq!(home.chips.len(), 1);
        assert_eq!(home.sections.len(), 1);
        let cards = &home.sections[0].cards;
        assert_eq!(cards.len(), 3);
        assert_eq!(cards[0].kind, EntityKind::Album);
        assert_eq!(cards[0].subtitle, "Artist");
        assert_eq!(cards[0].color, Some(0x112233));
        assert_eq!(cards[1].kind, EntityKind::Playlist);
        assert_eq!(cards[1].subtitle, "Spotify");
        assert_eq!(cards[1].art.pick(300).as_deref(), Some("https://img/p"));
        assert_eq!(cards[2].uri, COLLECTION_TRACKS_URI);
        assert_eq!(cards[2].title, "Liked Songs");
        assert_eq!(
            cards[2].art.pick(300).as_deref(),
            Some("https://misc.scdn.co/liked-songs/liked-songs-300.png")
        );
    }

    #[test]
    fn home_shelves_of_one_name_are_one() {
        let shelf = |title: Option<&str>, ids: &[&str]| {
            let cards: Vec<_> = ids.iter().map(|id| json!({"content": {"__typename": "AlbumResponseWrapper", "data": {"__typename": "Album", "uri": format!("spotify:album:{id}"), "name": id}}})).collect();
            json!({"data": {"title": title.map(|t| json!({"transformedLabel": t}))}, "sectionItems": {"items": cards}})
        };
        let items = [
            shelf(None, &["a", "b"]),
            shelf(Some("Recommended for today"), &["a", "c"]),
            shelf(Some("Recents"), &["a"]),
            shelf(Some("Recommended for today"), &["c", "d"]),
            shelf(None, &["e"]),
        ];
        let home = parse_home(&json!({"data": {"home": {"sectionContainer": {"sections": {"items": items}}}}}));
        let got: Vec<_> = home.sections.iter().map(|s| (s.title.as_str(), s.cards.iter().map(|c| c.title.as_str()).collect::<String>())).collect();
        assert_eq!(got, [("Listen now", "ab".into()), ("Recommended for today", "acd".into()), ("Recents", "a".into()), ("Listen now", "e".to_string())]);
    }

    #[test]
    fn parses_home_recents_list() {
        let v = json!({
            "data": {"home": {
                "sectionContainer": {"sections": {"items": [
                    {
                        "data": {"__typename": "HomeRecentlyPlayedSectionData", "title": {"transformedLabel": "Recents"}},
                        "sectionItems": {"items": [
                            {"content": {
                                "__typename": "ListResponseWrapper",
                                "data": {
                                    "__typename": "List",
                                    "items": {"items": [
                                        {"entity": {
                                            "__typename": "EntityResponseWrapper",
                                            "_uri": "spotify:artist:a1",
                                            "data": {
                                                "__typename": "Entity",
                                                "entityTypeTrait": {"type": "ENTITY_TYPE_ARTIST"},
                                                "identityTrait": {"name": "Artist One"},
                                                "typedEntity": {"__typename": "ArtistResponseWrapper"},
                                                "uri": "spotify:artist:a1",
                                                "visualIdentityTrait": {"sources": [{"url": "https://img/artist", "width": 300}]}
                                            }
                                        }},
                                        {"entity": {
                                            "__typename": "EntityResponseWrapper",
                                            "_uri": "spotify:collection:tracks",
                                            "data": {
                                                "__typename": "Entity",
                                                "entityTypeTrait": {"type": "ENTITY_TYPE_PLAYLIST"},
                                                "identityTrait": {"name": "Liked Songs"},
                                                "typedEntity": {"__typename": "UnknownType"},
                                                "uri": "spotify:collection:tracks"
                                            }
                                        }}
                                    ]}
                                }
                            }}
                        ]}
                    }
                ]}}
            }}
        });
        let home = parse_home(&v);
        assert!(home.sections[0].recent);
        let cards = &home.sections[0].cards;
        assert_eq!(cards.len(), 2);
        assert_eq!(cards[0].kind, EntityKind::Artist);
        assert!(cards[0].round);
        assert_eq!(cards[0].subtitle, "Artist");
        assert_eq!(cards[0].art.pick(300).as_deref(), Some("https://img/artist"));
        assert_eq!(cards[1].uri, COLLECTION_TRACKS_URI);
        assert_eq!(cards[1].title, "Liked Songs");
    }

    #[test]
    fn failed_track_lookups_do_not_become_playable_placeholders() {
        let uri = "spotify:track:example";
        let error = json!({"errors":[{"message":"temporary failure"}],"data":{"trackUnion":null}});
        assert!(track_lookup(&error, uri).is_none());
        for data in [json!(null), json!({})] {
            assert!(track_lookup(&json!({"data":{"trackUnion":data}}), uri).is_none());
        }
        let blocked = json!({"data":{"trackUnion":{"playability":{"playable":false}}}});
        assert!(!track_lookup(&blocked, uri).unwrap().playable);
        let song = json!({"data":{"trackUnion":{"name":"Song"}}});
        assert_eq!(track_lookup(&song, uri).unwrap().title, "Song");
    }

    #[test]
    fn parses_get_track_first_and_other_artists() {
        let v = json!({"data": {"trackUnion": {
            "uri": "spotify:track:t1", "name": "Song", "duration": {"totalMilliseconds": 1234},
            "firstArtist": {"items": [{"uri": "spotify:artist:a1", "profile": {"name": "One"}}]},
            "otherArtists": {"items": [{"uri": "spotify:artist:a2", "profile": {"name": "Two"}}]},
            "albumOfTrack": {"uri": "spotify:album:al", "name": "Album",
                "coverArt": {"extractedColors": {"colorRaw": {"hex": "#abcdef"}}, "sources": [{"url": "https://img/x", "width": 640}]}},
            "playability": {"playable": true}, "contentRating": {"label": "EXPLICIT"}
        }}});
        let t = parse_track(v.pointer("/data/trackUnion").unwrap(), "");
        assert_eq!(t.uri, "spotify:track:t1");
        assert_eq!(t.artist_names, "One, Two");
        assert_eq!(t.album.as_ref().unwrap().name, "Album");
        assert_eq!(t.duration_ms, 1234);
        assert_eq!(t.color, Some(0xabcdef));
        assert!(t.playable && t.explicit);
    }

    #[test]
    fn parses_search_groups_and_top_result() {
        let v = json!({"data": {"searchV2": {
            "topResultsV2": {"itemsV2": [
                {"item": {"__typename": "ArtistResponseWrapper", "data": {"__typename": "Artist",
                    "uri": "spotify:artist:a1", "profile": {"name": "Radiohead"},
                    "visuals": {"avatarImage": {"sources": [{"url": "https://img/av", "width": 300}]}}}}}
            ]},
            "tracksV2": {"items": [
                {"item": {"__typename": "TrackResponseWrapper", "data": {"__typename": "Track",
                    "uri": "spotify:track:t1", "name": "Creep", "duration": {"totalMilliseconds": 238640},
                    "artists": {"items": [{"profile": {"name": "Radiohead"}}]}}}}
            ]},
            "albumsV2": {"items": [{"__typename": "AlbumResponseWrapper", "data": {"__typename": "Album",
                "uri": "spotify:album:al", "name": "Pablo Honey", "artists": {"items": []},
                "coverArt": {"sources": [{"url": "https://img/al", "width": 300}]}}}]},
            "artists": {"items": []},
            "playlists": {"items": []}
        }}});
        let s = parse_search(&v, "radiohead");
        assert!(matches!(s.top, Some(TopResult::Card(_))));
        assert_eq!(s.tracks.len(), 1);
        assert_eq!(s.tracks[0].title, "Creep");
        assert_eq!(s.albums.len(), 1);
        assert_eq!(s.albums[0].title, "Pablo Honey");
    }

    #[test]
    fn parses_album_and_fills_track_art() {
        let v = json!({"data": {"albumUnion": {
            "__typename": "Album", "uri": "spotify:album:al", "name": "Album", "type": "ALBUM",
            "date": {"isoString": "1997-05-21T00:00:00Z", "precision": "DAY"},
            "artists": {"items": [{"uri": "spotify:artist:a1", "profile": {"name": "Radiohead"}}]},
            "coverArt": {"extractedColors": {"colorRaw": {"hex": "#607B8B"}}, "sources": [{"url": "https://img/cover", "width": 640}]},
            "tracksV2": {"items": [
                {"track": {"uri": "spotify:track:t1", "name": "Airbag", "duration": {"totalMilliseconds": 1000},
                    "artists": {"items": [{"profile": {"name": "Radiohead"}}]}}},
                {"track": {"uri": "spotify:track:t2", "name": "Paranoid Android", "duration": {"totalMilliseconds": 2000},
                    "artists": {"items": []}}}
            ]}
        }}});
        let a = parse_album(&v, "spotify:album:al");
        assert_eq!(a.title, "Album");
        assert_eq!(a.year, "1997");
        assert_eq!(a.total_ms, 3000);
        assert_eq!(a.tracks.len(), 2);
        assert_eq!(a.tracks[0].art.pick(300).as_deref(), Some("https://img/cover"));
        assert_eq!(a.tracks[0].album.as_ref().unwrap().uri, "spotify:album:al");
        assert_eq!(a.tracks[1].artist_names, "Radiohead");
    }

    #[test]
    fn parses_artist_discography() {
        let rel = json!({"uri": "spotify:album:x", "name": "X", "type": "ALBUM",
            "date": {"year": 2021}, "coverArt": {"sources": [{"url": "https://img/x", "width": 300}]}});
        let v = json!({"data": {"artistUnion": {
            "uri": "spotify:artist:a1", "profile": {"name": "Artist", "biography": {"text": "<b>bio</b>"}},
            "stats": {"monthlyListeners": 42, "followers": 7},
            "visuals": {"avatarImage": {"sources": [{"url": "https://img/av", "width": 640}]}},
            "discography": {
                "topTracks": {"items": [{"track": {"uri": "spotify:track:t", "name": "T", "duration": {"totalMilliseconds": 5}, "playcount": "27489481"}}]},
                "albums": {"items": [{"releases": {"items": [rel]}}]},
                "singles": {"items": []}, "compilations": {"items": []},
                "popularReleasesAlbums": {"items": []}
            }
        }}});
        let a = parse_artist(&v, "spotify:artist:a1");
        assert_eq!(a.name, "Artist");
        assert_eq!(a.bio, "bio");
        assert_eq!(a.monthly_listeners, 42);
        assert_eq!(a.top_tracks.len(), 1);
        assert_eq!(a.top_tracks[0].artist_names, "Artist");
        assert_eq!(a.top_tracks[0].playcount, Some(27_489_481));
        assert_eq!(a.albums.len(), 1);
        assert_eq!(a.albums[0].title, "X");
    }

    #[test]
    fn suggestions_are_words_and_things_to_open() {
        let v = json!({"data": {"searchV2": {
            "topResultsV2": {"itemsV2": [
                {"item": {"__typename": "SearchAutoCompleteEntityResponseWrapper", "data": {"__typename": "SearchAutoCompleteEntity", "text": "cupsize"}}},
                {"item": {"__typename": "ArtistResponseWrapper", "data": {"__typename": "Artist", "uri": "spotify:artist:a", "profile": {"name": "CUPSIZE"}}}},
            ]},
            "tracksV2": {"items": [{"item": {"__typename": "TrackResponseWrapper", "uri": "spotify:track:t", "data": {"__typename": "Track", "uri": "spotify:track:t", "name": "Cups",
                "contentRating": {"label": "EXPLICIT"}, "artists": {"items": [{"profile": {"name": "Anna"}, "uri": "spotify:artist:b"}]}}}}]}
        }}});
        let s = parse_suggestions(&v, "cup");
        assert_eq!((s.query.as_str(), s.words), ("cup", vec!["cupsize".to_string()]));
        let names: Vec<_> = s.items.iter().map(|(i, e)| (i.title.as_str(), *e)).collect();
        assert_eq!(names, [("CUPSIZE", false), ("Cups", true)]);
    }

    #[test]
    fn popular_records_go_where_they_belong() {
        let rel = |id: &str, kind: &str, year: u32| json!({"uri": format!("spotify:album:{id}"), "name": id, "type": kind, "date": {"year": year}});
        let v = json!({"data": {"artistUnion": {"uri": "spotify:artist:a1", "profile": {"name": "Artist"}, "discography": {
            "albums": {"items": [{"releases": {"items": [rel("old", "ALBUM", 2019)]}}]},
            "singles": {"items": [{"releases": {"items": [rel("one", "SINGLE", 2021)]}}]},
            "popularReleasesAlbums": {"items": [rel("two", "SINGLE", 2024), rel("ep", "EP", 2020), rel("new", "ALBUM", 2025), rel("best", "COMPILATION", 2022), rel("old", "ALBUM", 2019)]}
        }}}});
        let a = parse_artist(&v, "spotify:artist:a1");
        let names = |cards: &[Card]| cards.iter().map(|c| c.title.clone()).collect::<Vec<_>>();
        assert_eq!(names(&a.albums), ["new", "old"]);
        assert_eq!(names(&a.singles), ["two", "one", "ep"]);
        assert_eq!(names(&a.compilations), ["best"]);
        assert_eq!(names(&a.popular), ["two", "ep", "new", "best", "old"], "in the order of Spotify");
    }

    #[test]
    fn all_records_join_those_of_the_page() {
        let rel = |id: &str, kind: &str, year: u32| json!({"uri": format!("spotify:album:{id}"), "name": id, "type": kind, "date": {"year": year}});
        let v = json!({"data": {"artistUnion": {"uri": "spotify:artist:a1", "profile": {"name": "Artist"}, "discography": {
            "albums": {"items": [{"releases": {"items": [rel("new", "ALBUM", 2025)]}}]}
        }}}});
        let mut a = parse_artist(&v, "spotify:artist:a1");
        let more = json!({"data": {"artistUnion": {"discography": {"all": {"totalCount": 70, "items": [
            {"releases": {"items": [rel("new", "ALBUM", 2025)]}}, {"releases": {"items": [rel("first", "ALBUM", 2010)]}},
            {"releases": {"items": [rel("mid", "ALBUM", 2018)]}}, {"releases": {"items": [rel("one", "SINGLE", 2021)]}}
        ]}}}}});
        assert_eq!(add_records(&mut a, &more), 70);
        let names = |cards: &[Card]| cards.iter().map(|c| c.title.clone()).collect::<Vec<_>>();
        assert_eq!((names(&a.albums), names(&a.singles)), (vec!["new".into(), "mid".into(), "first".into()], vec!["one".into()]));
        assert_eq!(add_records(&mut a, &json!({"errors": []})), 0, "nothing more to ask for");
    }

    #[test]
    fn parses_artist_about_fields_and_decodes_entities() {
        let v = json!({"data": {"artistUnion": {
            "uri": "spotify:artist:a1",
            "profile": {
                "name": "Slowboy",
                "biography": {"text": "He said &#34;Phunk&#34; &amp; <a href=\"spotify:artist:a2\">friend</a>.", "type": "AUTOBIOGRAPHY"},
                "externalLinks": {"items": [{"name": "INSTAGRAM", "url": "https://instagram.com/x"}]}
            },
            "stats": {"monthlyListeners": 100, "followers": 20,
                "topCities": {"items": [{"city": "Berlin", "country": "DE", "numberOfListeners": 5}]}},
            "visuals": {"gallery": {"items": [{"sources": [{"url": "https://img/g1", "width": 640}]}]}},
            "onPlatformReputationTrait": {"verification": {"isRegistered": true, "isVerified": true}},
            "relatedContent": {
                "featuringV2": {"items": [{"data": {"__typename": "Playlist", "uri": "spotify:playlist:s1", "name": "This Is Slowboy"}}]},
                "relatedArtists": {"items": [{"uri": "spotify:artist:a3", "profile": {"name": "Near"}, "visuals": {"avatarImage": {"sources": [{"url": "https://img/n", "width": 640}]}}}]},
                "appearsOn": {"items": [{"releases": {"items": [{"uri": "spotify:album:g", "name": "Guest", "type": "SINGLE", "date": {"year": 2020},
                    "artists": {"items": [{"uri": "spotify:artist:a4", "profile": {"name": "Host"}}]}}]}}]}
            },
            "discography": {
                "latest": {"uri": "spotify:album:l", "name": "Last", "type": "EP", "date": {"year": 2026, "month": 7, "day": 17, "precision": "DAY"}, "tracks": {"totalCount": 2}},
                "topTracks": {"items": [{"track": {"uri": "spotify:track:t", "name": "T", "albumOfTrack": {"uri": "spotify:album:l"}}}]},
                "albums": {"totalCount": 1, "items": []},
                "singles": {"totalCount": 166, "items": []},
                "compilations": {"totalCount": 0, "items": []},
                "popularReleasesAlbums": {"items": [{"date": {"year": 2022}}]}
            }
        }}});
        let a = parse_artist(&v, "spotify:artist:a1");
        assert!(a.verified && a.is_registered);
        assert_eq!(a.bio, "He said \"Phunk\" & friend.");
        assert_eq!(a.bio_html, "He said &#34;Phunk&#34; &amp; <a href=\"spotify:artist:a2\">friend</a>.");
        assert_eq!(a.bio_type, "AUTOBIOGRAPHY");
        assert_eq!(a.external_links[0].name, "INSTAGRAM");
        assert_eq!(a.top_cities[0].city, "Berlin");
        assert_eq!(a.top_cities[0].listeners, 5);
        assert_eq!(a.gallery.len(), 1);
        assert_eq!(a.release_count, 167);
        assert_eq!(a.early_year, Some(2022));
        assert_eq!(a.editorial_playlists, vec!["This Is Slowboy"]);
        assert_eq!(a.featuring.iter().map(|c| c.title.as_str()).collect::<Vec<_>>(), ["This Is Slowboy"]);
        assert!(a.related.len() == 1 && a.related[0].title == "Near" && a.related[0].round);
        assert!(a.appears_on.len() == 1 && a.appears_on[0].subtitle == "Host");
        assert_eq!(a.latest.as_ref().map(|c| c.title.as_str()), Some("Last"));
        assert_eq!(a.releases["spotify:album:l"], ReleaseFacts { kind: "EP".into(), year: Some(2026), date: "2026-07-17".into(), songs: Some(2) });
        assert_eq!(a.top_tracks[0].album.as_ref().map(|a| a.name.as_str()), Some("Last"));
    }

    #[test]
    fn decodes_numeric_and_named_html_entities() {
        assert_eq!(
            decode_entities("&#34;Baile Bass&#34; &amp; &#39;x&#39; &#x27;y&#x27;"),
            "\"Baile Bass\" & 'x' 'y'"
        );
        assert_eq!(strip_html("<b>A</b> &amp; B &#34;C&#34;"), "A & B \"C\"");
    }

    #[test]
    fn a_playlist_owner_is_named_like_a_person() {
        let owner = |v: Value| library_owner(Some(&v), Some("me"));
        let login = "31abcdefghijklmnopqrstuvw0xy";
        assert_eq!(owner(json!({"username": login, "name": "Anna"})), "Anna");
        // Without a name the username is all there is.
        assert_eq!(owner(json!({"username": login, "name": " "})), login);
        assert_eq!(owner(json!({"username": login})), login);
        assert_eq!(owner(json!({"username": "ME", "name": "Mira"})), "You");
        assert_eq!(owner(json!({"username": login, "name": "You"})), login);
        // Somebody else may be called like the login of the viewer.
        assert_eq!(owner(json!({"username": login, "name": "me"})), "me");
        assert_eq!(owner(json!({"username": "spotify", "name": "Spotify"})), "Spotify");
        assert_eq!(owner(json!({"name": "Spotify"})), "Spotify");
        assert_eq!(library_owner(None, Some("")), "");
    }

    #[test]
    fn parses_playlist_summary_with_picture_size() {
        let v = json!({
            "attributes": {"name": "Top", "description": "desc", "pictureSize": [
                {"targetName": "small", "url": "https://img/s"},
                {"targetName": "default", "url": "https://img/d"},
                {"targetName": "large", "url": "https://img/l"}
            ]},
            "length": 50, "ownerUsername": "spotify"
        });
        let s = parse_playlist_summary(&v, "spotify:playlist:p");
        assert_eq!(s.title, "Top");
        assert_eq!(s.owner, "Spotify");
        assert_eq!(s.length, 50);
        assert_eq!(s.art.pick(300).as_deref(), Some("https://img/d"));
        assert_eq!(s.art.pick(640).as_deref(), Some("https://img/l"));
    }

    #[test]
    fn liked_songs_compare_the_newest_tracks_as_well_as_the_count() {
        let song = |id: &str| Track { uri: id.into(), ..Default::default() };
        let mut old = PlaylistPage { tracks: vec![song("a"), song("b"), song("c")], total_tracks: 3, ..Default::default() };
        let mut first = PlaylistPage { tracks: vec![song("a"), song("b")], total_tracks: 3, ..Default::default() };
        assert!(same_likes(&old, &first, 2));
        first.total_tracks = 2;
        assert!(!same_likes(&old, &first, 2), "removed an older track");
        first.total_tracks = 3;
        first.tracks[0] = song("new");
        assert!(!same_likes(&old, &first, 2), "a like and an unlike");
        old.tracks[0] = song("new");
        first.tracks[0].added_at = "2026-01-02".into();
        assert!(!same_likes(&old, &first, 2), "liked the same song again");
    }

    #[test]
    fn liked_songs_distinguish_an_empty_collection_from_an_incomplete_reply() {
        let page = |rows: Value| json!({"data":{"me":{"library":{"tracks":rows}}}});
        let mut tracks = Vec::new();
        for bad in [json!({"totalCount":0}), json!({"items":[]}), json!({"totalCount":1,"items":[]}),
            json!({"totalCount":1,"items":[null]})] {
            assert!(library_tracks_batch(&page(bad), 0, &mut tracks).is_err());
        }
        let empty = page(json!({"totalCount":0,"items":[]}));
        assert_eq!(library_tracks_batch(&empty, 0, &mut tracks).unwrap(), (0, 0));
        let start = page(json!({"totalCount":3,"items":[
            {"track":{"data":{"__typename":"NotFound"}}},
            {"track":{"_uri":"spotify:track:a","data":{"__typename":"Track"}},"addedAt":{"isoString":"2026-01-02"}}
        ]}));
        assert_eq!(library_tracks_batch(&start, 0, &mut tracks).unwrap(), (2, 3));
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].uri, "spotify:track:a");
        assert_eq!(tracks[0].added_at, "2026-01-02");
        let stalled = page(json!({"totalCount":3,"items":[]}));
        assert!(library_tracks_batch(&stalled, 2, &mut tracks).is_err());
    }

    #[test]
    fn like_playlist_uri_mapping_and_liked_songs_shape() {
        assert_eq!(
            playlist_id_from_uri(COLLECTION_TRACKS_URI),
            LIKED_SONGS_PLAYLIST_ID
        );
        assert_eq!(
            playlist_id_from_uri(LIKED_SONGS_URI),
            LIKED_SONGS_PLAYLIST_ID
        );
        assert_eq!(playlist_id_from_uri("spotify:playlist:abc"), "abc");
        assert_eq!(playlist_id_from_uri("abc"), "abc");
        let v = json!({
            "length": 103,
            "ownerUsername": "viewer",
            "attributes": {
                "name": "Liked Songs",
                "format": "liked-songs",
                "pictureSize": [
                    {"targetName": "default", "url": "https://misc.scdn.co/liked-songs/liked-songs-300.png"},
                    {"targetName": "xlarge", "url": "https://misc.scdn.co/liked-songs/liked-songs-640.png"}
                ]
            },
            "contents": {"pos": 0, "truncated": false, "items": [{"uri": "spotify:track:t1"}]}
        });
        let s = parse_playlist_summary(&v, LIKED_SONGS_URI);
        assert_eq!(s.title, "Liked Songs");
        assert_eq!(s.owner, "viewer");
        assert_eq!(s.length, 103);
        assert_eq!(s.art.sources.len(), 2);
        assert_eq!(
            s.art.pick(640).as_deref(),
            Some("https://misc.scdn.co/liked-songs/liked-songs-640.png")
        );
    }

    #[test]
    fn parses_graphql_playlist_page_with_uids_and_track_duration() {
        let v = json!({"data": {"playlistV2": {
            "__typename": "Playlist",
            "name": "Mix",
            "description": "<b>desc</b>",
            "ownerV2": {"data": {"username": "viewer", "name": "Viewer"}},
            "members": {"items": [
                {"isOwner": true, "user": {"data": {"username": "viewer", "name": "Viewer"}}},
                {"isOwner": false, "user": {"data": {"username": "anna", "name": "Anna"}}}
            ]},
            "images": {"items": [{"sources": [
                {"url": "https://img/640", "width": 640, "height": 640}
            ]}]},
            "content": {
                "totalCount": 3,
                "items": [
                    {"uid": "uid-a", "addedAt": {"isoString": "2026-01-02T03:04:05Z"},
                     "addedBy": {"data": {"username": "anna", "name": "Anna"}},
                     "itemV2": {"__typename": "TrackResponseWrapper", "data": {
                        "__typename": "Track", "uri": "spotify:track:a", "name": "A",
                        "trackDuration": {"totalMilliseconds": 1000},
                        "artists": {"items": [{"profile": {"name": "Art"}, "uri": "spotify:artist:1"}]},
                        "albumOfTrack": {"uri": "spotify:album:al", "name": "Album",
                            "coverArt": {"sources": [{"url": "https://img/a", "width": 300}]}},
                        "playability": {"playable": true}, "contentRating": {"label": "EXPLICIT"},
                        "trackNumber": 1, "discNumber": 1
                    }}},
                    {"uid": "uid-ep", "itemV2": {"__typename": "EpisodeResponseWrapper", "data": {
                        "__typename": "Episode", "uri": "spotify:episode:e", "name": "Ep"
                    }}},
                    {"uid": "uid-b", "itemV2": {"__typename": "TrackResponseWrapper", "data": {
                        "__typename": "Track", "uri": "spotify:track:b", "name": "B",
                        "trackDuration": {"totalMilliseconds": 2000},
                        "artists": {"items": []},
                        "albumOfTrack": {"uri": "spotify:album:al", "name": "Album"},
                        "playability": {"playable": false}
                    }}}
                ]
            }
        }}});
        let pl = v.pointer("/data/playlistV2").unwrap();
        let mut page = graphql_playlist_meta(pl, "spotify:playlist:p");
        assert_eq!(page.title, "Mix");
        assert_eq!(page.description, "desc");
        assert_eq!((page.owner.as_str(), page.owner_id.as_str()), ("Viewer", "viewer"));
        let mut own = page.clone();
        normalize_playlist_owner(&mut own, Some("VIEWER"));
        assert_eq!(own.owner, "You");
        normalize_playlist_owner(&mut page, Some("somebody"));
        assert_eq!(page.owner, "Viewer");
        assert_eq!(page.total_tracks, 3);
        assert_eq!(page.art.sources.len(), 1);
        let raw = parse_graphql_playlist_page(pl, &mut page);
        assert_eq!(raw, 3);
        // Episode entries are skipped; track uids stay aligned with tracks.
        assert_eq!(page.tracks.len(), 2);
        assert_eq!(page.uids, vec!["uid-a", "uid-b"]);
        assert_eq!(page.tracks[0].uri, "spotify:track:a");
        assert_eq!(page.tracks[0].duration_ms, 1000);
        assert_eq!(page.tracks[0].added_at, "2026-01-02T03:04:05Z");
        assert_eq!(page.members.len(), 2);
        assert_eq!((page.members[1].name.as_str(), page.members[1].username.as_str()), ("Anna", "anna"));
        assert_eq!(page.added_by.len(), 2);
        assert_eq!((page.added_by[0].name.as_str(), page.added_by[0].username.as_str()), ("Anna", "anna"));
        assert!(page.added_by[1].name.is_empty());
        normalize_playlist_owner(&mut page, Some("ANNA"));
        assert_eq!(page.members[1].name, "You");
        assert_eq!(page.added_by[0].name, "You");
        assert!(page.tracks[0].explicit);
        assert_eq!(page.tracks[1].duration_ms, 2000);
        assert!(page.tracks[1].added_at.is_empty());
        assert!(!page.tracks[1].playable);
    }

    #[test]
    fn parses_library_v3_items() {
        let v = json!({"data": {"me": {"libraryV3": {
            "totalCount": 8,
            "items": [
                {"pinned": true, "addedAt": null, "item": {"__typename": "LibraryPseudoPlaylistResponseWrapper",
                    "_uri": "spotify:collection:tracks", "data": {
                        "__typename": "PseudoPlaylist", "name": "Liked Songs", "count": 103,
                        "uri": "spotify:collection:tracks",
                        "image": {"sources": [{"url": "https://liked/300", "width": 300}]}}}},
                {"pinned": false, "addedAt": {"isoString": "2026-03-01T10:00:00Z"},
                    "playedAt": {"isoString": "2026-12-22T19:00:00Z"},
                    "item": {"__typename": "PlaylistResponseWrapper",
                    "_uri": "spotify:playlist:p1", "data": {
                        "__typename": "Playlist", "name": "My list",
                        "ownerV2": {"data": {"username": "viewer"}},
                        "images": {"items": [{"sources": [{"url": "https://p/300", "width": 300}]}]}}}},
                {"pinned": false, "item": {"__typename": "PlaylistResponseWrapper",
                    "_uri": "spotify:playlist:bad", "data": {"__typename": "NotFound"}}},
                {"pinned": false, "item": {"__typename": "ArtistResponseWrapper",
                    "_uri": "spotify:artist:ar", "data": {
                        "__typename": "Artist", "profile": {"name": "Artist"},
                        "uri": "spotify:artist:ar",
                        "visuals": {"avatarImage": {"sources": [{"url": "https://ar/160", "width": 160}]}}}}},
                {"pinned": false, "item": {"__typename": "AlbumResponseWrapper",
                    "_uri": "spotify:album:al", "data": {
                        "__typename": "Album", "name": "Record",
                        "artists": {"items": [{"profile": {"name": "A1"}, "uri": "spotify:artist:1"}]},
                        "coverArt": {"sources": [{"url": "https://al/300", "width": 300}]}}}},
                {"pinned": false, "item": {"__typename": "LibraryFolderResponseWrapper",
                    "_uri": "spotify:user:viewer:folder:abc123", "data": {
                        "__typename": "Folder", "name": "Folder", "playlistCount": 2}}},
                {"pinned": false, "item": {"__typename": "PodcastResponseWrapper",
                    "_uri": "spotify:show:s1", "data": {
                        "__typename": "Podcast", "name": "Show", "publisher": {"name": "Pub"}}}},
                {"pinned": false, "item": {"__typename": "AudiobookResponseWrapper",
                    "_uri": "spotify:show:b1", "data": {
                        "__typename": "Audiobook", "name": "Book", "authorsV2": [{"name": "Author"}]}}}
            ]
        }}}});
        let lib = parse_library_v3_page(&v, Some("viewer"));
        assert_eq!(lib.total_count, 8);
        assert_eq!(lib.items.len(), 7);
        assert_eq!((lib.items[0].added_at.as_str(), lib.items[0].played_at.as_str()), ("", ""));
        assert_eq!(lib.items[1].added_at, "2026-03-01T10:00:00Z");
        assert_eq!(lib.items[1].played_at, "2026-12-22T19:00:00Z");
        assert_eq!((lib.items[5].kind, lib.items[5].subtitle.as_str()), (LibraryKind::Show, "Pub"));
        assert_eq!((lib.items[6].kind, lib.items[6].subtitle.as_str()), (LibraryKind::Audiobook, "Author"));
        assert_eq!(lib.items[0].kind, LibraryKind::LikedSongs);
        assert_eq!(lib.items[0].count, Some(103));
        assert!(lib.items[0].pinned);
        assert_eq!(lib.items[1].kind, LibraryKind::Playlist);
        assert_eq!(lib.items[1].subtitle, "You");
        assert_eq!(lib.items[2].kind, LibraryKind::Artist);
        assert_eq!(lib.items[2].name, "Artist");
        assert_eq!(lib.items[3].kind, LibraryKind::Album);
        assert_eq!(lib.items[3].subtitle, "A1");
        assert_eq!(lib.items[4].kind, LibraryKind::Folder);
        assert_eq!(lib.items[4].count, Some(2));
    }

    #[test]
    fn search_pages_append_without_duplicates() {
        let playlist = |id: &str| {
            json!({"data": {"__typename": "Playlist", "uri": format!("spotify:playlist:{id}"), "name": id}})
        };
        let first = json!({"data": {"searchV2": {
            "playlists": {"totalCount": 5, "items": [playlist("a"), playlist("b")]},
            "users": {"totalCount": 0, "items": []}
        }}});
        let mut s = parse_search(&first, "q");
        assert_eq!(s.playlists.len(), 2);
        assert_eq!(s.next.get(&SearchGroup::Playlists), Some(&0));
        assert_eq!(s.next.get(&SearchGroup::Profiles), None);

        let page = |ids: &[&str], next: Value| {
            let items: Vec<Value> = ids.iter().map(|id| playlist(id)).collect();
            parse_search(
                &json!({"data": {"searchV2": {"playlists": {
                    "totalCount": 5, "items": items, "pagingInfo": {"nextOffset": next}
                }}}}),
                "q",
            )
        };
        s.extend(SearchGroup::Playlists, page(&["b", "a", "c"], json!(3)));
        assert_eq!(s.next.get(&SearchGroup::Playlists), Some(&3));
        s.extend(SearchGroup::Playlists, page(&["c", "d"], Value::Null));
        let titles: Vec<&str> = s.playlists.iter().map(|c| c.title.as_str()).collect();
        assert_eq!(titles, ["a", "b", "c", "d"]);
        assert!(s.next.is_empty());
    }

    #[test]
    fn skips_video_tracks_in_search() {
        let v = json!({"data": {"searchV2": {
            "topResultsV2": {"itemsV2": [{"item": {"data": {
                "__typename": "Track", "uri": "spotify:track:v", "name": "Clip",
                "trackMediaType": "VIDEO"
            }}}]},
            "tracksV2": {"items": [
                {"item": {"data": {
                    "__typename": "Track", "uri": "spotify:track:v", "name": "Clip",
                    "trackMediaType": "VIDEO"
                }}},
                {"item": {"data": {
                    "__typename": "Track", "uri": "spotify:track:a", "name": "Song",
                    "trackMediaType": "AUDIO"
                }}}
            ]}
        }}});
        let s = parse_search(&v, "q");
        assert!(s.top.is_none());
        assert_eq!(s.tracks.len(), 1);
        assert_eq!(s.tracks[0].uri, "spotify:track:a");
    }

    #[test]
    fn parses_search_filters_and_recent_searches() {
        let v = json!({"data": {"searchV2": {
            "tracksV2": {"items": [{"item": {"data": {
                "__typename": "Track", "uri": "spotify:track:t1", "name": "Song",
                "artists": {"items": [{"uri": "spotify:artist:a1", "profile": {"name": "Artist"}}]},
                "albumOfTrack": {"uri": "spotify:album:al1", "name": "Album"},
                "duration": {"totalMilliseconds": 1000}
            }}}]},
            "users": {"items": [{"__typename": "UserResponseWrapper", "data": {
                "__typename": "User", "uri": "spotify:user:bob", "displayName": "Bob",
                "username": "bob", "avatar": {"sources": [{"url": "https://img/u", "width": 64}]}
            }}]},
            "podcasts": {"items": [{"__typename": "PodcastResponseWrapper", "data": {
                "__typename": "Podcast", "uri": "spotify:show:s1", "name": "Show",
                "publisher": {"name": "Pub"},
                "coverArt": {"sources": [{"url": "https://img/s", "width": 300}]}
            }}]},
            "audiobooks": {"items": [{"data": {
                "__typename": "Audiobook", "uri": "spotify:show:b1", "name": "Book",
                "authorsV2": [{"name": "Author"}]
            }}]},
            "episodes": {"items": [{"data": {
                "__typename": "Episode", "uri": "spotify:episode:e1", "name": "Ep",
                "podcastV2": {"data": {"name": "Show"}}
            }}]},
            "authors": {"items": [{"__typename": "AuthorResponseWrapper", "data": {
                "__typename": "AuthorV2", "uri": "spotify:author:au1", "name": "Writer",
                "visualIdentity": {"squareCoverImage": {"image": {"data": {
                    "sources": [{"url": "https://img/au", "width": 64}]
                }}}}
            }}]}
        }}});
        let s = parse_search(&v, "q");
        assert_eq!(s.tracks.len(), 1);
        assert_eq!(s.profiles.len(), 1);
        assert!(s.profiles[0].round);
        assert_eq!(s.profiles[0].subtitle, "Profile · bob");
        assert_eq!(s.podcasts.len(), 1);
        assert_eq!(s.podcasts[0].subtitle, "Pub");
        assert_eq!(s.audiobooks.len(), 1);
        assert_eq!(s.audiobooks[0].subtitle, "Author");
        assert_eq!(s.episodes.len(), 1);
        assert_eq!(s.episodes[0].subtitle, "Show");
        assert_eq!(s.authors.len(), 1);
        assert_eq!(s.authors[0].art.sources[0].url, "https://img/au");

        let recent = parse_recent_search_item(&json!({
            "__typename": "Track", "data": {
                "__typename": "Track", "uri": "spotify:track:t1", "name": "Song",
                "artists": {"items": [{"uri": "spotify:artist:a1", "profile": {"name": "Artist"}}]},
                "albumOfTrack": {"uri": "spotify:album:al1", "name": "Album",
                    "coverArt": {"sources": [{"url": "https://img/t", "width": 300}]}},
                "duration": {"totalMilliseconds": 1000}
            }
        }))
        .unwrap();
        assert_eq!(recent.kind, EntityKind::Track);
        assert_eq!(recent.subtitle, "Track · Artist");
        assert_eq!(recent.art.sources[0].url, "https://img/t");
        assert!(parse_recent_search_item(&json!({"data": {"__typename": "NotFound"}})).is_none());
    }

    #[test]
    fn parses_profile_view_and_people() {
        use crate::proto::{field_bytes, field_string, field_varint};
        let mut playlist = Vec::new();
        field_string(&mut playlist, 1, "spotify:playlist:p1");
        field_string(&mut playlist, 2, "Mix");
        field_string(&mut playlist, 3, "spotify:mosaic:aa:bb:cc:dd");
        field_string(&mut playlist, 5, "Owner");
        let mut popular = Vec::new();
        field_string(&mut popular, 1, "spotify:playlist:p2");
        field_varint(&mut popular, 4, 1_699_330);
        field_string(&mut popular, 5, "Owner");
        let mut main = Vec::new();
        field_string(&mut main, 1, "spotify:user:bob");
        field_string(&mut main, 2, "Bob");
        field_string(&mut main, 3, "https://img/u");
        field_varint(&mut main, 4, 12);
        field_varint(&mut main, 5, 7);
        field_varint(&mut main, 6, 1);
        field_bytes(&mut main, 8, &playlist);
        field_bytes(&mut main, 8, &popular);
        field_varint(&mut main, 9, 3);
        field_varint(&mut main, 11, 1);
        field_varint(&mut main, 23, 1);
        field_string(&mut main, 25, "he/him");
        field_string(&mut main, 26, "PL");
        field_string(&mut main, 27, "bio");
        let view = parse_profile_view(&main).unwrap();
        assert_eq!(view.username, "bob");
        assert_eq!(view.display_name, "Bob");
        assert_eq!(view.followers, 12);
        assert_eq!(view.following, 7);
        assert!(view.is_following);
        assert!(view.is_verified);
        assert_eq!(view.public_playlists.len(), 2);
        assert_eq!(
            view.public_playlists[0].art.sources[0].url,
            "https://mosaic.scdn.co/300/aabbccdd"
        );
        assert_eq!(view.public_playlists[0].subtitle, "Owner");
        assert_eq!(view.public_playlists[1].subtitle, "1699330 followers");
        assert_eq!(view.total_public_playlists, 3);
        assert_eq!(view.pronouns, "he/him");
        assert_eq!(view.bio, "bio");
        assert_eq!(view.image.sources[0].url, "https://img/u");

        let mut person = Vec::new();
        field_string(&mut person, 1, "spotify:artist:a1");
        field_string(&mut person, 2, "Artist");
        field_string(&mut person, 3, "https://img/a");
        let mut people = Vec::new();
        field_bytes(&mut people, 1, &person);
        let cards = parse_profile_people(&people);
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].kind, EntityKind::Artist);
        assert!(cards[0].round);
        assert_eq!(image_url("spotify:image:abc"), "https://i.scdn.co/image/abc");
        assert_eq!(
            image_url("spotify:mosaic:aa:bb:cc"),
            "https://mosaic.scdn.co/300/aabbcc"
        );
        assert_eq!(image_url("https://img/x"), "https://img/x");
    }

    #[test]
    fn parses_top_artists_from_profile_query() {
        let v = serde_json::json!({
            "data": {"me": {"profile": {"topArtists": {"items": [
                {"data": {
                    "__typename": "Artist",
                    "uri": "spotify:artist:a1",
                    "profile": {"name": "One"},
                    "visuals": {"avatarImage": {"sources": [
                        {"url": "spotify:image:abc", "width": 300, "height": 300}
                    ]}}
                }},
                {"data": {"__typename": "Track"}}
            ]}}}}
        });
        let cards = parse_top_artists(&v);
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].uri, "spotify:artist:a1");
        assert_eq!(cards[0].title, "One");
        assert_eq!(cards[0].kind, EntityKind::Artist);
        assert!(cards[0].round);
        assert_eq!(cards[0].art.sources[0].url, "https://i.scdn.co/image/abc");
    }

    #[test]
    fn new_releases_of_followed_artists_come_with_their_day() {
        let album = |id: &str, day: &str| {
            json!({ "content": { "__typename": "AlbumResponseWrapper", "data": {
                "__typename": "Album", "albumType": "SINGLE", "name": id, "uri": format!("spotify:album:{id}"),
                "artists": { "items": [{ "profile": { "name": "One" } }, { "profile": { "name": "Two" } }] },
                "coverArt": { "sources": [{ "height": 300, "url": "https://i.scdn.co/image/x", "width": 300 }] },
                "date": { "isoString": day, "precision": "DAY" }
            } } })
        };
        let episode = json!({ "content": { "data": { "__typename": "Episode", "uri": "spotify:episode:e" } } });
        let v = json!({ "data": { "whatsNewFeedItems": { "items": [
            album("old", "2026-12-18T00:00:00Z"), episode, album("new", "2026-12-25T00:00:00Z"), album("old", "2026-12-18T00:00:00Z"),
        ] } } });
        let all = parse_whats_new(&v);
        let said: Vec<_> = all.iter().map(|(c, day)| (c.title.as_str(), c.subtitle.as_str(), &day[..10])).collect();
        assert_eq!(said, [("new", "One, Two", "2026-12-25"), ("old", "One, Two", "2026-12-18")]);
        assert!(parse_whats_new(&json!({})).is_empty());
    }
}
