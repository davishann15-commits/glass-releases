//! Endpoint inventory extracted from Spotify.dll strings / xpui JS.
//! Verified live on 2026-12-19 where marked `[verified]`.

pub const SPCLIENT_BASE: &str = "https://spclient.wg.spotify.com";
pub const API_PARTNER_BASE: &str = "https://api-partner.spotify.com";
pub const ACCOUNTS_BASE: &str = "https://accounts.spotify.com";
pub const LOGIN5_V4_LOGIN: &str = "https://login5.spotify.com/v4/login";
pub const AP_BASE: &str = "https://ap.spotify.com";

/// `[verified]` GET with Bearer token -> JSON playlist metadata + item URIs.
pub const PATH_PLAYLIST_V2: &str = "/playlist/v2/playlist/";
/// `[verified]` GET with Bearer token -> JSON rootlist (user's saved playlists/folders).
pub const PATH_ROOTLIST_V2: &str = "/playlist/v2/user/";
/// `[verified]` POST ListChanges JSON -> creates a playlist, returns `{uri, revision}`.
pub const PATH_PLAYLIST_CREATE: &str = "/playlist/v2/playlist";
/// `[verified]` POST ListChanges JSON -> rootlist add/remove/move/update.
pub const PATH_ROOTLIST_CHANGES: &str = "/rootlist/changes";
/// `[verified]` POST ListChanges JSON -> playlist metadata/attribute changes.
pub const PATH_PLAYLIST_CHANGES: &str = "/changes";
/// `[verified]` GET with Bearer token -> protobuf user profile.
pub const PATH_IDENTITY_USER_USERNAME: &str = "/identity/v3/user/username/";
/// `[verified]` spclient `/user-profile-view/v3` profile/followers/following.
pub const PATH_USER_PROFILE_V3: &str = "/user-profile-view/v3/profile/";
/// `[verified]` POST persisted GraphQL query with Bearer token.
pub const PATH_PATHFINDER_V2_QUERY: &str = "/pathfinder/v2/query";
/// `[verified]` POST protobuf `AutoplayContextRequest{context_uri,recent_track_uri}`
/// -> JSON autoplay context (`uri`, `metadata`, `pages[].tracks[].uri`).
pub const PATH_CONTEXT_RESOLVE_AUTOPLAY: &str = "/context-resolve/v1/autoplay";

pub const PATH_CLIENTTOKEN: &str = "/clienttoken/v1/clienttoken";
pub const PATH_DEVICE_AUTH_REFRESH: &str = "/device-auth/v1/refresh";
pub const PATH_STORAGE_RESOLVE_AUDIO: &str = "/storage-resolve/v2/files/audio/";
pub const PATH_SEARCHVIEW_V3: &str = "/searchview/v3/search";
pub const PATH_EXTENDED_METADATA_V3_BATCH: &str = "/extended-metadata/v3/extensions/batch-get";
pub const PATH_EXTENDED_METADATA_V3_CONFIGS: &str = "/extended-metadata/v3/configs/get-all";
pub const PATH_EXTENDED_METADATA_V0: &str = "/extended-metadata/v0/extended-metadata";

/// xpui web-player playback endpoints (host resolved as `@webgate`, usually spclient).
pub const PATH_TRACK_PLAYBACK_MEDIA: &str = "/track-playback/v1/media/";
pub const PATH_MANIFESTS_V9_SOURCES: &str = "/manifests/v9/json/sources/";
pub const PATH_MELODY_LICENSE_URL: &str = "/melody/v1/license_url";
/// `https://seektables.spotifycdn.com/v1/seektable/{file_id}`
pub const SEEKTABLE_BASE: &str = "https://seektables.spotifycdn.com/v1/seektable/";

/// OAuth2 / token endpoints from Spotify.dll strings.
pub const PATH_ACCOUNTS_TOKEN: &str = "/api/token";
pub const PATH_ACCOUNTS_LOGOUT: &str = "/api/logout/v1";
pub const PATH_OAUTH2_AUTH: &str = "/oauth2/v2/auth";
pub const PATH_OAUTH2_DEVICE_AUTHORIZE: &str = "/oauth2/device/authorize";
