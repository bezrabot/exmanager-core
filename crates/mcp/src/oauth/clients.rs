use super::store::{REGISTRATION_WINDOW_SECONDS, Store};
use super::{ClientRecord, Method, OAuth, SCOPE, hash, network_url, secret, valid_secret};
use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use base64::{Engine, engine::general_purpose::STANDARD};
use oxide_auth::primitives::registrar::{
    BoundClient, Client, ClientMap, ClientUrl, PreGrant, RegisteredUrl, Registrar, RegistrarError,
};
use oxide_auth::primitives::scope::Scope;
use serde::Deserialize;
use serde_json::json;
use std::collections::HashMap;
use subtle::ConstantTimeEq;
use url::{Host, Position, Url};

use super::http::{failure, unavailable};

#[derive(Deserialize)]
pub(super) struct ClientMetadata {
    client_id: Option<String>,
    client_name: Option<String>,
    redirect_uris: Vec<String>,
    #[serde(default)]
    token_endpoint_auth_method: Method,
    token_endpoint_auth_methods_supported: Option<Vec<String>>,
    grant_types: Option<Vec<String>>,
    response_types: Option<Vec<String>>,
}

impl ClientMetadata {
    fn record(self, method: Method) -> Option<ClientRecord> {
        let grants = self.grant_types.as_deref();
        if self.redirect_uris.is_empty()
            || self.redirect_uris.len() > 16
            || self.redirect_uris.iter().any(|url| !valid_redirect(url))
            || grants.is_some_and(|values| {
                !values.iter().any(|g| g == "authorization_code")
                    || values
                        .iter()
                        .any(|g| g != "authorization_code" && g != "refresh_token")
            })
            || self.response_types.is_some_and(|values| values != ["code"])
        {
            return None;
        }
        let name = self.client_name.unwrap_or_else(|| "MCP client".into());
        if name.trim().is_empty() || name.len() > 256 || name.chars().any(char::is_control) {
            return None;
        }
        Some(ClientRecord {
            name,
            redirects: self.redirect_uris,
            method,
            secret_hash: None,
        })
    }

    fn accepts_public_client(&self) -> bool {
        self.token_endpoint_auth_method == Method::None
            || self
                .token_endpoint_auth_methods_supported
                .as_ref()
                .is_some_and(|methods| methods.iter().any(|method| method == "none"))
    }
}

fn valid_redirect(s: &str) -> bool {
    s.len() <= 2048
        && !s
            .bytes()
            .any(|b| b.is_ascii_control() || b == b' ' || b == b'\\')
        && Url::parse(s).is_ok_and(|url| {
            network_url(&url)
                && !url.query_pairs().any(|(key, _)| {
                    matches!(
                        key.as_ref(),
                        "code" | "state" | "iss" | "error" | "error_description" | "error_uri"
                    )
                })
        })
}

fn matches_redirect(allowed: &str, requested: &str) -> bool {
    if allowed == requested {
        return true;
    }
    let (Ok(a), Ok(b)) = (Url::parse(allowed), Url::parse(requested)) else {
        return false;
    };
    // Only the port may vary for an RFC 8252 IP loopback redirect.
    let loopback = match a.host() {
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        _ => false,
    };
    loopback
        && a.scheme() == "http"
        && a.as_str() == allowed
        && b.as_str() == requested
        && a[..Position::BeforePort] == b[..Position::BeforePort]
        && a[Position::AfterPort..] == b[Position::AfterPort..]
}

pub(super) async fn register(
    State(oauth): State<OAuth>,
    body: Result<Json<ClientMetadata>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let Ok(Json(body)) = body else {
        return failure("invalid_client_metadata");
    };
    if body.redirect_uris.is_empty() || body.redirect_uris.iter().any(|uri| !valid_redirect(uri)) {
        return failure("invalid_redirect_uri");
    }
    let method = body.token_endpoint_auth_method;
    let Some(mut client) = body.record(method) else {
        return failure("invalid_client_metadata");
    };
    let Ok(id) = secret() else {
        return unavailable();
    };
    let mut result = json!({
        "client_id": id, "client_name": client.name, "redirect_uris": client.redirects,
        "token_endpoint_auth_method": method, "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
    });
    if method != Method::None {
        let Ok(value) = secret() else {
            return unavailable();
        };
        client.secret_hash = Some(hash(value.as_bytes()));
        result["client_secret"] = json!(value);
        result["client_secret_expires_at"] = json!(0);
    }
    let now = super::now();
    match oauth
        .0
        .store
        .write(now, |tx| Store::register_pending(tx, &id, &client, now))
    {
        Ok(true) => (StatusCode::CREATED, Json(result)).into_response(),
        Ok(false) => (
            StatusCode::TOO_MANY_REQUESTS,
            [(header::RETRY_AFTER, REGISTRATION_WINDOW_SECONDS.to_string())],
            Json(json!({"error": "temporarily_unavailable"})),
        )
            .into_response(),
        Err(_) => unavailable(),
    }
}

/// Never fetch a client-supplied URL unless the operator approved that exact
/// document. Do not follow redirects, use ambient proxies or read unbounded bodies.
pub(super) async fn cimd(oauth: &OAuth, id: &str) -> Option<ClientRecord> {
    if !oauth.0.cimd.iter().any(|allowed| allowed == id) {
        return None;
    }
    let mut response = oauth.0.http.get(id).send().await.ok()?;
    if response.status() != StatusCode::OK {
        return None;
    }
    let mut data = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if data.len() + chunk.len() > 16_384 {
            return None;
        }
        data.extend_from_slice(&chunk);
    }
    let doc: ClientMetadata = serde_json::from_slice(&data).ok()?;
    if doc.client_id.as_deref() != Some(id)
        || doc.client_name.is_none()
        || !doc.accepts_public_client()
    {
        return None;
    }
    doc.record(Method::None)
}

/// Oxide-auth owns redirect binding, negotiation and grant processing. This
/// registrar replaces its password store with hashes of random client secrets.
pub(super) struct ClientRegistrar<'a> {
    id: &'a str,
    client: &'a ClientRecord,
    map: ClientMap,
}

impl<'a> ClientRegistrar<'a> {
    pub fn new(id: &'a str, client: &'a ClientRecord, redirect: Option<&str>) -> Option<Self> {
        let redirect = redirect.unwrap_or(client.redirects.first()?);
        if !valid_redirect(redirect)
            || !client
                .redirects
                .iter()
                .any(|s| matches_redirect(s, redirect))
        {
            return None;
        }
        let chosen = RegisteredUrl::Exact(redirect.parse().ok()?);
        let mut map = ClientMap::new();
        map.register_client(Client::public(id, chosen, SCOPE.parse().ok()?));
        Some(Self { id, client, map })
    }
}

impl Registrar for ClientRegistrar<'_> {
    fn bound_redirect<'a>(&self, bound: ClientUrl<'a>) -> Result<BoundClient<'a>, RegistrarError> {
        self.map.bound_redirect(bound)
    }

    fn negotiate(
        &self,
        client: BoundClient,
        scope: Option<Scope>,
    ) -> Result<PreGrant, RegistrarError> {
        self.map.negotiate(client, scope)
    }

    fn check(&self, id: &str, pass: Option<&[u8]>) -> Result<(), RegistrarError> {
        let valid = match (self.client.secret_hash, pass) {
            (None, None) => self.client.method == Method::None,
            (Some(saved), Some(pass)) => bool::from(saved.ct_eq(&hash(pass))),
            _ => false,
        };
        (self.id == id && valid)
            .then_some(())
            .ok_or(RegistrarError::Unspecified)
    }
}

pub(super) struct Authentication {
    pub id: String,
    pub method: Method,
    pub secret: Option<String>,
}

impl Authentication {
    pub fn parse(headers: &HeaderMap, form: &mut HashMap<String, String>) -> Option<Self> {
        let id = form.get("client_id").cloned();
        let body_secret = form.remove("client_secret");
        let mut auth = headers.get_all(header::AUTHORIZATION).iter();
        if let Some(value) = auth.next() {
            if body_secret.is_some() || auth.next().is_some() {
                return None;
            }
            let (scheme, value) = value.to_str().ok()?.split_once(' ')?;
            if !scheme.eq_ignore_ascii_case("Basic") {
                return None;
            }
            let decoded = String::from_utf8(STANDARD.decode(value).ok()?).ok()?;
            let (name, secret) = decoded.split_once(':')?;
            if !valid_secret(name) || !valid_secret(secret) || id.is_some_and(|id| id != name) {
                return None;
            }
            Some(Self {
                id: name.into(),
                method: Method::ClientSecretBasic,
                secret: Some(secret.into()),
            })
        } else {
            let id = id?;
            if body_secret
                .as_deref()
                .is_some_and(|value| !valid_secret(value))
            {
                return None;
            }
            let method = if body_secret.is_some() {
                Method::ClientSecretPost
            } else {
                Method::None
            };
            Some(Self {
                id,
                method,
                secret: body_secret,
            })
        }
    }

    // Only generated URL-safe strings reach this adapter. Normalize post to
    // basic *after* verifying the registered method, including on refresh.
    pub fn oxide_header(&self) -> Option<String> {
        let secret = self.secret.as_ref()?;
        Some(format!(
            "Basic {}",
            STANDARD.encode(format!("{}:{secret}", self.id))
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_redirect_except_for_native_loopback_port() {
        let uri = "https://client.test/callback";
        assert!(valid_redirect(uri));
        assert!(matches_redirect(uri, uri));
        for other in [
            "https://client.test/callback/",
            "https://client.test:443/callback",
            "https://else.test/callback",
        ] {
            assert!(!matches_redirect(uri, other));
        }
        for other in [
            "http://client.test/cb",
            "https://u@client.test/cb",
            "https://client.test/cb#x",
            "https://client.test/cb?%63ode=a",
            "https://client.test\\cb",
        ] {
            assert!(!valid_redirect(other));
        }
        assert!(matches_redirect(
            "http://127.0.0.1:123/cb",
            "http://127.0.0.1:456/cb"
        ));
        assert!(!matches_redirect(
            "http://127.0.0.1:123/cb",
            "http://127.0.0.1:456/else"
        ));
    }

    #[test]
    fn cimd_allows_public_auth_only_when_declared() {
        let doc = |extra: &str| {
            serde_json::from_str::<ClientMetadata>(&format!(
            r#"{{"client_name":"Example","redirect_uris":["https://client.test/callback"]{extra}}}"#,
        )).unwrap()
        };
        assert!(!doc("").accepts_public_client());
        assert!(doc(r#", "token_endpoint_auth_method": "none""#).accepts_public_client());
        assert!(
            doc(r#", "token_endpoint_auth_methods_supported": ["private_key_jwt", "none"]"#)
                .accepts_public_client()
        );
        assert!(doc("").record(Method::None).is_some());
    }

    #[test]
    fn rejects_multiple_client_authentication_methods() {
        let id = "a".repeat(43);
        let secret = "b".repeat(43);
        let mut headers = HeaderMap::new();
        headers.insert(
            header::AUTHORIZATION,
            format!("Basic {}", STANDARD.encode(format!("{id}:{secret}")))
                .parse()
                .unwrap(),
        );
        let mut body = HashMap::from([("client_secret".into(), secret)]);
        assert!(Authentication::parse(&headers, &mut body).is_none());
        let auth = Authentication::parse(&headers, &mut body).unwrap();
        assert_eq!(auth.id, id);
        assert!(auth.oxide_header().is_some());
    }
}
