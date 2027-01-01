//! MCP OAuth settings, identity lookup and administrator commands.
pub(crate) mod account;
mod browser;
mod clients;
mod friends;
pub(crate) mod http;
mod store;
pub(crate) mod web;

use crate::callers::{Callers, bearer};
use ::http::{HeaderMap, HeaderValue};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::Utc;
use exmanager_core::people::PersonId;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io;
use std::path::Path;
use std::sync::Arc;
use store::Store;
use url::{Host, Url};

pub(crate) const SCOPE: &str = "mcp";
const RESOURCE_METADATA: &str = "/.well-known/oauth-protected-resource/mcp";
/// A self-made invitation lives one hour, like the administrator's default.
const SELF_INVITE_SECONDS: u32 = 3600;
const SERVER_METADATA: &str = "/.well-known/oauth-authorization-server";

#[derive(Clone)]
pub struct OAuth(Arc<Settings>);

struct Settings {
    store: Store,
    issuer: String,
    resource: String,
    challenge: HeaderValue,
    cimd: Vec<String>,
    http: reqwest::Client,
    friends: Option<friends::Settings>,
}

#[derive(Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Method {
    None,
    #[default]
    ClientSecretBasic,
    ClientSecretPost,
}

#[derive(Serialize, Deserialize)]
struct ClientRecord {
    name: String,
    redirects: Vec<String>,
    secret_hash: Option<[u8; 32]>,
    method: Method,
}

impl OAuth {
    /// Use a mode-0700 directory outside Git and one canonical origin for
    /// discovery, audience binding and the browser. CIMD URLs are operator-approved.
    pub fn open(dir: &Path, issuer: &str, cimd: &[String]) -> io::Result<Self> {
        let issuer = canonical_issuer(issuer).ok_or_else(|| {
            io::Error::other("issuer must be an HTTPS origin (HTTP is only allowed on loopback)")
        })?;
        if cimd.iter().any(|id| !valid_cimd_url(id)) {
            return Err(io::Error::other(
                "CIMD allowlist requires canonical HTTPS document URLs",
            ));
        }
        let store = Store::open(dir, &issuer)?;
        let resource = format!("{issuer}/mcp");
        let challenge = HeaderValue::from_str(&format!(
            "Bearer resource_metadata=\"{issuer}{RESOURCE_METADATA}\", scope=\"{SCOPE}\"",
        ))
        .map_err(|_| io::Error::other("invalid issuer"))?;
        let http = reqwest::Client::builder()
            .https_only(true)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(5))
            .build()
            .map_err(|_| io::Error::other("cannot initialize CIMD HTTPS client"))?;
        Ok(Self(Arc::new(Settings {
            store,
            issuer,
            resource,
            challenge,
            cimd: cimd.to_vec(),
            http,
            friends: None,
        })))
    }

    /// The canonical origin this server is known by; `/mcp` answers to its name.
    pub fn issuer(&self) -> &str {
        &self.0.issuer
    }

    /// The caller must pass the link directly to the intended person, not a log.
    pub fn invite(&self, person: &PersonId, seconds: u32) -> io::Result<String> {
        self.invitation(person, seconds, true)
    }

    fn invitation(
        &self,
        person: &PersonId,
        seconds: u32,
        browser_allowed: bool,
    ) -> io::Result<String> {
        if person.0.trim().is_empty() || person.0.chars().any(char::is_control) || seconds > 86_400
        {
            return Err(io::Error::other(
                "expected a person ID and an invitation lifetime of at most 86400 seconds",
            ));
        }
        let raw = secret()?;
        let now = now();
        store_result(self.0.store.write(now, |tx| {
            Store::invite(
                tx,
                &raw,
                &person.0,
                now + i64::from(seconds),
                browser_allowed,
            )
        }))?;
        Ok(format!("{}/signin#{raw}", self.0.issuer))
    }

    /// Invalidate every grant, outstanding code and unused invitation for the
    /// person without changing any matters. A new invitation restores access.
    pub fn revoke(&self, person: &PersonId) -> io::Result<()> {
        store_result(self.0.store.write(now(), |tx| Store::end(tx, &person.0)))
    }

    pub(crate) fn challenge(&self) -> HeaderValue {
        self.0.challenge.clone()
    }
}

impl Callers for OAuth {
    fn invite_self(&self, who: &PersonId) -> Option<String> {
        self.invitation(who, SELF_INVITE_SECONDS, false).ok()
    }

    fn who(&self, headers: &HeaderMap) -> Option<PersonId> {
        let token = bearer(headers).filter(|v| valid_secret(v))?;
        let conn = self.0.store.connection().ok()?;
        Store::owner(&conn, token, "access", now())
            .ok()
            .flatten()
            .map(PersonId)
    }
}

fn now() -> i64 {
    Utc::now().timestamp()
}

fn store_result<T>(result: rusqlite::Result<T>) -> io::Result<T> {
    result.map_err(|_| io::Error::other("authorization state unavailable"))
}

fn secret() -> io::Result<String> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|_| io::Error::other("random source unavailable"))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

fn hash(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

fn valid_secret(text: &str) -> bool {
    text.len() == 43
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
}

fn loopback(url: &Url) -> bool {
    match url.host() {
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        Some(Host::Domain("localhost")) => true,
        _ => false,
    }
}

fn network_url(url: &Url) -> bool {
    url.host().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
        && (url.scheme() == "https" || url.scheme() == "http" && loopback(url))
}

fn canonical_issuer(text: &str) -> Option<String> {
    let url = Url::parse(text).ok()?;
    (network_url(&url) && url.path() == "/" && url.query().is_none())
        .then(|| url.origin().ascii_serialization())
}

fn valid_cimd_url(text: &str) -> bool {
    Url::parse(text).is_ok_and(|url| {
        network_url(&url)
            && url.scheme() == "https"
            && matches!(url.host(), Some(Host::Domain(host)) if host.contains('.'))
            && !loopback(&url)
            && url.path() != "/"
            && url.query().is_none()
            && url.as_str() == text
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_configured_origin_names_the_resource() {
        assert_eq!(
            canonical_issuer("https://MCP.example:443/").as_deref(),
            Some("https://mcp.example")
        );
        assert_eq!(
            canonical_issuer("http://[::1]:42").as_deref(),
            Some("http://[::1]:42")
        );
        for other in [
            "http://mcp.example",
            "https://x.test/mcp",
            "https://x.test/#",
            "https://x.test/?x",
            "https://u@x.test",
        ] {
            assert_eq!(canonical_issuer(other), None, "{other}");
        }
    }

    #[test]
    fn cimd_is_a_canonical_https_document_not_a_local_address() {
        assert!(valid_cimd_url("https://client.example/oauth/client.json"));
        for other in [
            "http://client.example/client.json",
            "https://127.0.0.1/x",
            "https://client.example/",
            "https://client.example/x?q",
            "https://client.example/x#",
        ] {
            assert!(!valid_cimd_url(other), "{other}");
        }
    }

    #[test]
    fn one_can_invite_oneself_and_revoke_ends_that_too() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::Builder::new()
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir()
            .unwrap();
        let oauth = OAuth::open(dir.path(), "http://127.0.0.1:1", &[]).unwrap();
        let me = PersonId("invented-account".into());
        let link = oauth.invite_self(&me).expect("a link");
        let key = link.strip_prefix("http://127.0.0.1:1/signin#").unwrap();
        let conn = oauth.0.store.connection().unwrap();
        let owner = Store::owner(&conn, key, "invite", now()).unwrap();
        assert_eq!(owner.as_deref(), Some("invented-account"));
        oauth.revoke(&me).unwrap();
        assert_eq!(Store::owner(&conn, key, "invite", now()).unwrap(), None);
    }

    #[test]
    fn secrets_are_opaque_and_hashes_are_stable() {
        assert!(valid_secret("abcdefghijklmnopqrstuvwx0123456789-abcdefgh"));
        assert!(!valid_secret(&"!".repeat(43)));
        assert!(!valid_secret("short"));
        assert_eq!(
            hash(b"abc"),
            [
                0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea, 0x41, 0x41, 0x40, 0xde, 0x5d, 0xae,
                0x22, 0x23, 0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c, 0xb4, 0x10, 0xff, 0x61,
                0xf2, 0x00, 0x15, 0xad,
            ]
        );
    }
}
