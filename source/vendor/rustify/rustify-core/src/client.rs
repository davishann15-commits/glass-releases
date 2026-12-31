use crate::auth::AuthSession;
use crate::error::SpotifyError;
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, RANGE, USER_AGENT};
use reqwest::Method;
use serde_json::Value;
use rustify_proto::USER_AGENT as SPOTIFY_UA;

pub const SPOTIFY_DESKTOP_VERSION: &str = rustify_proto::DESKTOP_VERSION;
pub const SPOTIFY_USER_AGENT: &str = SPOTIFY_UA;

static ACCEPT_LANGUAGE: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// Sets the `Accept-Language` sent to Spotify, so its labels come back in the UI's language.
pub fn set_accept_language(value: Option<String>) {
    if let Ok(mut slot) = ACCEPT_LANGUAGE.lock() {
        *slot = value;
    }
}

fn accept_language() -> Option<String> {
    ACCEPT_LANGUAGE.lock().ok().and_then(|v| v.clone())
}

/// The primary language tag ("id" from "id-ID,id;q=0.9"), with its country where the language is
/// written in two ways.
pub fn language_code() -> Option<String> {
    let full = accept_language()?;
    let first = full.split([',', ';']).next()?;
    let code = first.split('-').next().unwrap_or(first);
    Some(if matches!(code, "pt" | "zh") { first } else { code }.to_string())
}

/// Thin authenticated HTTP client for Spotify spclient / api-partner.
///
/// Can be built either from a static token (`ApiClient::new`) or from a shared
/// auto-refreshing [`AuthSession`] (`ApiClient::from_session`). With a session,
/// requests refresh near expiry and transparently retry once on HTTP 401.
#[derive(Clone)]
pub struct ApiClient {
    http: reqwest::Client,
    token: String,
    session: Option<AuthSession>,
}

impl ApiClient {
    pub fn new(token: &str) -> Self {
        Self {
            http: build_http(),
            token: token.to_string(),
            session: None,
        }
    }

    pub fn from_session(session: &AuthSession) -> Self {
        Self {
            http: build_http(),
            token: String::new(),
            session: Some(session.clone()),
        }
    }

    async fn bearer(&self) -> Result<String, SpotifyError> {
        if let Some(session) = &self.session {
            return session.token().await;
        }
        if self.token.is_empty() {
            return Err(SpotifyError::MissingToken);
        }
        Ok(self.token.clone())
    }

    async fn send_auth<F>(&self, build: F) -> Result<reqwest::Response, SpotifyError>
    where
        F: Fn(&str) -> reqwest::RequestBuilder,
    {
        let token = self.bearer().await?;
        let resp = build(&token).send().await?;
        if resp.status().as_u16() == 401 {
            if let Some(session) = &self.session {
                if let Ok(new_token) = session.refresh_after_unauthorized(&token).await {
                    if new_token != token {
                        return Ok(build(&new_token).send().await?);
                    }
                }
            }
        }
        Ok(resp)
    }

    /// Forces a fresh access token from the backing session. Used when a
    /// PlayPlay license call returns 403 for every format, which can happen
    /// when an access token was invalidated by another Spotify process.
    pub async fn force_refresh(&self) -> bool {
        match &self.session {
            Some(session) => session.refresh().await.is_ok(),
            None => false,
        }
    }

    pub async fn get_json(&self, url: &str) -> Result<Value, SpotifyError> {
        let resp = self
            .send_auth(|token| {
                let mut req = self.http
                    .get(url)
                    .header(AUTHORIZATION, format!("Bearer {token}"))
                    .header(ACCEPT, "application/json")
                    .header(USER_AGENT, SPOTIFY_UA)
                    .header("App-Platform", "Win32")
                    .header("Spotify-App-Version", SPOTIFY_DESKTOP_VERSION);
                if let Some(lang) = accept_language() {
                    req = req.header(reqwest::header::ACCEPT_LANGUAGE, lang);
                }
                req
            })
            .await?;
        decode_json(resp).await
    }

    pub async fn get_bytes(&self, url: &str, accept: &str) -> Result<Vec<u8>, SpotifyError> {
        self.get_with_headers(url, &[("Accept", accept)]).await
    }

    pub async fn get_with_headers(&self, url: &str, headers: &[(&str, &str)]) -> Result<Vec<u8>, SpotifyError> {
        let resp = self
            .send_auth(|token| {
                let mut req = self.http
                    .get(url)
                    .header(AUTHORIZATION, format!("Bearer {token}"))
                    .header(USER_AGENT, SPOTIFY_UA)
                    .header("App-Platform", "Win32")
                    .header("Spotify-App-Version", SPOTIFY_DESKTOP_VERSION);
                for (key, value) in headers {
                    req = req.header(*key, *value);
                }
                req
            })
            .await?;
        decode_bytes(resp).await
    }

    pub async fn post_json(&self, url: &str, body: &Value) -> Result<Value, SpotifyError> {
        let resp = self
            .send_auth(|token| {
                let mut req = self.http
                    .request(Method::POST, url)
                    .header(AUTHORIZATION, format!("Bearer {token}"))
                    .header(ACCEPT, "application/json")
                    .header(CONTENT_TYPE, "application/json")
                    .header(USER_AGENT, SPOTIFY_UA)
                    .header("App-Platform", "Win32")
                    .header("Spotify-App-Version", SPOTIFY_DESKTOP_VERSION);
                if let Some(lang) = accept_language() {
                    req = req.header(reqwest::header::ACCEPT_LANGUAGE, lang);
                }
                req.json(body)
            })
            .await?;
        decode_json(resp).await
    }

    /// Any other method, with or without a body.
    pub async fn send_json(&self, method: Method, url: &str, body: Option<&Value>) -> Result<Vec<u8>, SpotifyError> {
        let resp = self
            .send_auth(|token| {
                let req = self.http
                    .request(method.clone(), url)
                    .header(AUTHORIZATION, format!("Bearer {token}"))
                    .header(USER_AGENT, SPOTIFY_UA)
                    .header("App-Platform", "Win32")
                    .header("Spotify-App-Version", SPOTIFY_DESKTOP_VERSION);
                match body {
                    Some(body) => req.json(body),
                    None => req,
                }
            })
            .await?;
        decode_bytes(resp).await
    }

    /// Authenticated POST with raw bytes and caller-provided headers. A
    /// `User-Agent` in `headers` overrides the default desktop UA.
    pub async fn post_bytes_with_headers(
        &self,
        url: &str,
        body: Vec<u8>,
        headers: &[(&str, &str)],
    ) -> Result<Vec<u8>, SpotifyError> {
        let has_ua = headers
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("user-agent"));
        let body = std::sync::Arc::new(body);
        let resp = self
            .send_auth(|token| {
                let mut req = self
                    .http
                    .request(Method::POST, url)
                    .header(AUTHORIZATION, format!("Bearer {token}"));
                for (k, v) in headers {
                    req = req.header(*k, *v);
                }
                if !has_ua {
                    req = req.header(USER_AGENT, SPOTIFY_UA);
                }
                req.body((*body).clone())
            })
            .await?;
        decode_bytes(resp).await
    }

    /// Unauthenticated GET with caller-provided headers (e.g. CDN audio).
    pub async fn get_public_bytes(
        &self,
        url: &str,
        headers: &[(&str, &str)],
    ) -> Result<Vec<u8>, SpotifyError> {
        let has_ua = headers
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("user-agent"));
        let mut req = self.http.request(Method::GET, url);
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        if !has_ua {
            req = req.header(USER_AGENT, SPOTIFY_UA);
        }
        let resp = req.send().await?;
        decode_bytes(resp).await
    }

    /// Unauthenticated GET that hands over the body as it arrives. `offset`
    /// asks for the rest of a file after an interrupted download.
    pub async fn open_public(
        &self,
        url: &str,
        offset: u64,
    ) -> Result<reqwest::Response, SpotifyError> {
        let resp = self
            .http
            .request(Method::GET, url)
            .header(RANGE, format!("bytes={offset}-"))
            .send()
            .await?;
        let status = resp.status().as_u16();
        if !resp.status().is_success() {
            let body = resp.text().await.unwrap_or_default();
            return Err(SpotifyError::Status { status, body });
        }
        if offset > 0 && status != 206 {
            return Err(SpotifyError::Status {
                status,
                body: "server ignored the range request".into(),
            });
        }
        Ok(resp)
    }
}

fn build_http() -> reqwest::Client {
    crate::proxy::client_builder()
        .user_agent(SPOTIFY_UA)
        .build()
        .expect("build reqwest client")
}

async fn decode_json(resp: reqwest::Response) -> Result<Value, SpotifyError> {
    let bytes = decode_bytes(resp).await?;
    Ok(serde_json::from_slice(&bytes)?)
}

async fn decode_bytes(resp: reqwest::Response) -> Result<Vec<u8>, SpotifyError> {
    let status = resp.status().as_u16();
    let bytes = resp.bytes().await?;
    if !(200..300).contains(&status) {
        let body = String::from_utf8_lossy(&bytes).to_string();
        return Err(SpotifyError::Status { status, body });
    }
    Ok(bytes.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    #[tokio::test]
    async fn spotify_is_asked_for_the_language_of_the_app() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut buf = [0; 4096];
            let n = s.read(&mut buf).unwrap();
            s.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}").unwrap();
            String::from_utf8_lossy(&buf[..n]).to_lowercase()
        });
        set_accept_language(Some("fr-FR,fr;q=0.9".into()));
        ApiClient::new("t").get_json(&url).await.unwrap();
        set_accept_language(None);
        assert!(server.join().unwrap().contains("accept-language: fr-fr,fr;q=0.9\r\n"));
    }
}
