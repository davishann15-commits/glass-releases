//! Spotify Canvas metadata + public MP4 download for a track.

use crate::client::ApiClient;
use crate::error::SpotifyError;
use crate::pathfinder::Pathfinder;
use serde_json::json;

#[derive(Clone, Debug, Default)]
pub struct CanvasInfo {
    pub uri: String,
    pub kind: String,
    pub file_id: Option<String>,
    pub url: Option<String>,
}

/// Loads Canvas metadata via the web-player `canvas` query.
pub async fn load_canvas(
    pf: &Pathfinder,
    track_uri: &str,
) -> Result<Option<CanvasInfo>, SpotifyError> {
    let v = pf
        .web("canvas", json!({ "trackUri": track_uri }))
        .await?;
    let Some(c) = v
        .pointer("/data/trackUnion/canvas")
        .filter(|c| !c.is_null())
    else {
        return Ok(None);
    };
    Ok(Some(CanvasInfo {
        uri: c.get("uri").and_then(|x| x.as_str()).unwrap_or("").to_string(),
        kind: c.get("type").and_then(|x| x.as_str()).unwrap_or("").to_string(),
        file_id: c
            .get("fileId")
            .and_then(|x| x.as_str())
            .map(String::from),
        url: c.get("url").and_then(|x| x.as_str()).map(String::from),
    }))
}

/// Downloads the public Canvas media (video loop / gif / image) from Spotify's
/// CDN. Video decoding for display is a UI concern.
pub async fn download_canvas(api: &ApiClient, info: &CanvasInfo) -> Result<Vec<u8>, SpotifyError> {
    let url = info.url.as_deref().ok_or_else(|| SpotifyError::Status {
        status: 0,
        body: "canvas metadata has no url".into(),
    })?;
    api.get_public_bytes(url, &[]).await
}
