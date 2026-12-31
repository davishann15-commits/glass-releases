//! The proxy that every connection of the app goes through.
//!
//! All HTTP clients start at [`client_builder`], so no request goes around the chosen proxy.
//! A client keeps the proxy it was built with.

use crate::error::SpotifyError;
use crate::login::{form_encode, read_private, write_private};
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, RwLock};
use std::time::Duration;

/// Where unusable settings lead: nothing listens on port 0. A direct connection instead would
/// show the address that the proxy was there to hide.
const NOWHERE: &str = "http://127.0.0.1:0";
/// The parser below reqwest takes at most 65534 bytes. It drops a longer address without an
/// error, and the connection is direct then.
const MAX_URL: usize = 65_000;
/// A mistyped address often never answers, and systems give up only after minutes.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProxyMode {
    /// The proxy of the system or of variables like `HTTPS_PROXY`, if there is one.
    #[default]
    Auto,
    Off,
    Http,
    Socks4,
    Socks5,
}

impl ProxyMode {
    pub const ALL: [Self; 5] = [Self::Auto, Self::Off, Self::Http, Self::Socks4, Self::Socks5];

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Off => "No proxy",
            Self::Http => "HTTP",
            Self::Socks4 => "SOCKS4",
            Self::Socks5 => "SOCKS5",
        }
    }

    /// Whether the listener has to name the proxy.
    pub fn is_manual(self) -> bool {
        !matches!(self, Self::Auto | Self::Off)
    }

    /// Whether the proxy can ask for a name and a password.
    pub fn has_login(self) -> bool {
        matches!(self, Self::Http | Self::Socks5)
    }
}

/// No field has a default in the file: another JSON object there must not read as `Auto`.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxySettings {
    pub mode: ProxyMode,
    pub host: String,
    pub port: u16,
    /// Empty for a proxy without a login.
    pub username: String,
    pub password: String,
}

impl fmt::Debug for ProxySettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ProxySettings({:?}, <redacted address and login>)", self.mode)
    }
}

impl ProxySettings {
    /// The address of the proxy together with its login. `None` when the mode has no address,
    /// or when there is no usable one.
    pub fn url(&self) -> Option<String> {
        let scheme = match self.mode {
            ProxyMode::Auto | ProxyMode::Off => return None,
            ProxyMode::Http => "http",
            ProxyMode::Socks4 => "socks4",
            // With the `h` the proxy looks up names, not the DNS of this network.
            ProxyMode::Socks5 => "socks5h",
        };
        let host = self.host.trim();
        // Other characters would start another part of the address.
        if self.port == 0 || !host.chars().all(|c| c.is_alphanumeric() || ".-_:[]".contains(c)) {
            return None;
        }
        let url = reqwest::Url::parse(&format!("http://{host}:{}", self.port)).ok()?;
        let login = if self.mode.has_login() && !(self.username.is_empty() && self.password.is_empty()) {
            format!("{}:{}@", form_encode(&self.username), form_encode(&self.password))
        } else {
            String::new()
        };
        Some(format!("{scheme}://{login}{}:{}", url.host_str()?, self.port)).filter(|url| url.len() < MAX_URL)
    }

    /// Starts an HTTP client with these settings instead of the current ones.
    pub fn client_builder(&self) -> reqwest::ClientBuilder {
        let builder = reqwest::Client::builder();
        match self.mode {
            ProxyMode::Auto => return builder,
            ProxyMode::Off => return builder.no_proxy(),
            _ => (),
        }
        let proxy = self.url().and_then(|url| reqwest::Proxy::all(url).ok());
        let proxy = proxy.unwrap_or_else(|| reqwest::Proxy::all(NOWHERE).expect("a valid address"));
        let builder = builder.proxy(proxy).connect_timeout(CONNECT_TIMEOUT);
        if self.mode == ProxyMode::Socks4 {
            builder.dns_resolver(Arc::new(Ipv4Only))
        } else {
            builder
        }
    }
}

/// SOCKS4 has no room for IPv6, and reqwest asks the proxy for the first address of a name.
struct Ipv4Only;

impl Resolve for Ipv4Only {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let found: Vec<_> = tokio::net::lookup_host((name.as_str(), 0)).await?.filter(|a| a.is_ipv4()).collect();
            Ok(Box::new(found.into_iter()) as Addrs)
        })
    }
}

static CURRENT: LazyLock<RwLock<ProxySettings>> = LazyLock::new(|| RwLock::new(load(&path())));

fn path() -> PathBuf {
    crate::user_data::data_dir().join("proxy.json")
}

fn load(path: &Path) -> ProxySettings {
    // The error of `read_private` cannot tell: a lost encryption key is "not found" as well.
    if matches!(path.try_exists(), Ok(false)) {
        return ProxySettings::default();
    }
    // There was a choice, and nobody knows which. Without a host this one leads nowhere.
    let unknown = ProxySettings { mode: ProxyMode::Http, ..Default::default() };
    read_private(path).map_or(unknown, |(settings, _)| settings)
}

/// The settings that new HTTP clients get.
pub fn current() -> ProxySettings {
    CURRENT.read().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Saves `settings` and uses them for every HTTP client that is built from now on.
///
/// # Errors
///
/// Fails when the file cannot be written. The current settings stay then.
pub fn set(settings: ProxySettings) -> Result<(), SpotifyError> {
    write_private(&path(), &settings)?;
    *CURRENT.write().unwrap_or_else(|e| e.into_inner()) = settings;
    Ok(())
}

/// Starts an HTTP client that uses the current proxy. The app builds all of its clients here.
pub fn client_builder() -> reqwest::ClientBuilder {
    current().client_builder()
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{engine::general_purpose::STANDARD, Engine};
    use std::io::{copy, Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::mpsc::{channel, Receiver};

    const USER: &str = "us er@home";
    const PASSWORD: &str = "p:a/s%41ß";

    fn settings(mode: ProxyMode, host: &str, port: u16) -> ProxySettings {
        ProxySettings { mode, host: host.into(), port, ..Default::default() }
    }

    fn take<const N: usize>(stream: &mut TcpStream) -> [u8; N] {
        let mut bytes = [0; N];
        stream.read_exact(&mut bytes).unwrap();
        bytes
    }

    /// Text after a byte with its length.
    fn text(stream: &mut TcpStream) -> String {
        let mut bytes = vec![0; take::<1>(stream)[0].into()];
        stream.read_exact(&mut bytes).unwrap();
        String::from_utf8(bytes).unwrap()
    }

    fn until(stream: &mut TcpStream, end: &str) -> String {
        let mut bytes = Vec::new();
        while !bytes.ends_with(end.as_bytes()) {
            bytes.extend(take::<1>(stream));
        }
        String::from_utf8(bytes).unwrap()
    }

    /// Answers `ok` to everybody who gets here.
    fn server() -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                until(&mut stream, "\r\n\r\n");
                stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok").unwrap();
            }
        });
        port
    }

    /// A proxy for one connection that speaks all protocols and tells what it was asked for.
    fn proxy() -> (u16, Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let mut client = listener.accept().unwrap().0;
            let c = &mut client;
            let (seen, port, reply): (String, u16, &[u8]) = match take(c) {
                [4] => {
                    let [_, high, low, ip @ ..] = take::<7>(c);
                    until(c, "\0");
                    let port = u16::from_be_bytes([high, low]);
                    (format!("{}:{port}", std::net::Ipv4Addr::from(ip)), port, &[0, 90, 0, 0, 0, 0, 0, 0])
                }
                [5] => {
                    let login = text(c).contains('\u{2}');
                    c.write_all(&[5, if login { 2 } else { 0 }]).unwrap();
                    let mut seen = String::new();
                    if login {
                        take::<1>(c);
                        seen = format!("{}:{}@", text(c), text(c));
                        c.write_all(&[1, 0]).unwrap();
                    }
                    assert_eq!(take(c), [5, 1, 0, 3], "a name and not an address");
                    let host = text(c);
                    let port = u16::from_be_bytes(take(c));
                    (format!("{seen}{host}:{port}"), port, &[5, 0, 0, 1, 0, 0, 0, 0, 0, 0])
                }
                // The tunnel to an HTTPS server ends here.
                _ => return tx.send(until(c, "\r\n\r\n")).unwrap(),
            };
            tx.send(seen).unwrap();
            c.write_all(reply).unwrap();
            let mut server = TcpStream::connect(("127.0.0.1", port)).unwrap();
            server.write_all(until(c, "\r\n\r\n").as_bytes()).unwrap();
            copy(&mut server, c).unwrap();
        });
        (port, rx)
    }

    async fn get(settings: &ProxySettings, url: &str) -> reqwest::Result<String> {
        settings.client_builder().build()?.get(url).send().await?.text().await
    }

    #[tokio::test]
    async fn socks_carries_requests_and_logins() {
        let server = server();
        let url = format!("http://localhost:{server}/");
        // SOCKS4 gets an address, even where the name has an IPv6 one first.
        for (mode, username, password, expected) in [
            (ProxyMode::Socks4, USER, PASSWORD, format!("127.0.0.1:{server}")),
            (ProxyMode::Socks5, "", "", format!("localhost:{server}")),
            (ProxyMode::Socks5, USER, PASSWORD, format!("{USER}:{PASSWORD}@localhost:{server}")),
        ] {
            let (port, seen) = proxy();
            let settings = ProxySettings { username: username.into(), password: password.into(), ..settings(mode, " localhost ", port) };
            assert_eq!(get(&settings, &url).await.unwrap(), "ok", "{mode:?}");
            assert_eq!(seen.recv().unwrap(), expected);
        }
    }

    #[tokio::test]
    async fn http_tunnels_and_logs_in() {
        let (port, seen) = proxy();
        let settings = ProxySettings { username: USER.into(), password: PASSWORD.into(), ..settings(ProxyMode::Http, "127.0.0.1", port) };
        get(&settings, "https://spotify.invalid/").await.unwrap_err();
        let request = seen.recv().unwrap();
        assert!(request.starts_with("ONNECT spotify.invalid:443 "), "{request}");
        assert!(request.contains(&format!("Basic {}\r\n", STANDARD.encode(format!("{USER}:{PASSWORD}")))), "{request}");
    }

    #[tokio::test]
    async fn unusable_settings_do_not_connect_directly() {
        let url = format!("http://127.0.0.1:{}/", server());
        assert_eq!(get(&settings(ProxyMode::Off, "", 0), &url).await.unwrap(), "ok");
        for mode in ProxyMode::ALL.into_iter().filter(|m| m.is_manual()) {
            for host in ["", " ", "a b", "a/b", "a?b", "a#b", "a\\b", "a%62", "a{b}", "a`b", "a\"b", "user@host", "host:1", "http://host", "[::1", "::1"] {
                let settings = settings(mode, host, 1080);
                assert_eq!(settings.url(), None, "{mode:?} {host:?}");
                get(&settings, &url).await.unwrap_err();
            }
            assert_eq!(settings(mode, "host", 0).url(), None, "no port");
            assert_eq!(settings(mode, &"a".repeat(1 << 16), 1080).url(), None, "longer than any address");
        }
        let password = "%".repeat(1 << 15);
        assert_eq!(ProxySettings { password, ..settings(ProxyMode::Socks5, "host", 1080) }.url(), None);
    }

    #[test]
    fn addresses_of_usable_settings() {
        let url = |mode, host| settings(mode, host, 80).url().unwrap();
        assert_eq!(url(ProxyMode::Http, "Proxy_1.example"), "http://proxy_1.example:80");
        assert_eq!(url(ProxyMode::Socks4, "10.0.0.1"), "socks4://10.0.0.1:80");
        assert_eq!(url(ProxyMode::Socks5, "[::1]"), "socks5h://[::1]:80");
        assert_eq!(url(ProxyMode::Socks5, "прокси.рф"), "socks5h://xn--h1adldfi.xn--p1ai:80");
        assert_eq!(settings(ProxyMode::Auto, "host", 80).url(), None);
        let secret = ProxySettings { password: "a@b".into(), ..settings(ProxyMode::Http, "host", 80) };
        assert_eq!(secret.url().unwrap(), "http://:a%40b@host:80");
    }

    #[test]
    fn a_choice_survives_a_restart_and_damage_does_not_undo_it() {
        let dir = std::env::temp_dir().join(format!("rustify-proxy-test-{}", std::process::id()));
        let path = dir.join("proxy.json");
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(load(&path), ProxySettings::default(), "Auto before the first choice");
        let chosen = ProxySettings { username: USER.into(), password: PASSWORD.into(), ..settings(ProxyMode::Socks5, "host", 1080) };
        write_private(&path, &chosen).unwrap();
        assert_eq!(load(&path), chosen);
        assert!(!format!("{chosen:?}").contains("host") && !format!("{chosen:?}").contains(PASSWORD));
        // On macOS the key of a test belongs to its thread, so another thread has lost it.
        let elsewhere = std::thread::scope(|s| s.spawn(|| load(&path)).join().unwrap());
        assert!(elsewhere == chosen || cfg!(target_os = "macos") && leads_nowhere(&elsewhere));
        for damage in ["", "{", "{}", "[]", r#"{"mode":"auto"}"#, r#"{"dpapi_v1":"YWJj"}"#, r#"{"keychain_v1":"YWJj"}"#] {
            std::fs::write(&path, damage).unwrap();
            assert!(leads_nowhere(&load(&path)), "{damage}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn leads_nowhere(settings: &ProxySettings) -> bool {
        settings.mode.is_manual() && settings.url().is_none()
    }
}
