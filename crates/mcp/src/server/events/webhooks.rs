//! Short-lived authenticated webhooks. Only operator-approved HTTPS hosts can
//! be contacted, and every connection is pinned to a checked public address.

use super::{
    Credential, ExManager, Page, Subscription, complete, forbidden, new_id, overloaded, timestamp,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use exmanager_core::{Millis, people::PersonId};
use hmac::{Hmac, Mac};
use rmcp::{
    ErrorData,
    model::{CustomRequest, CustomResult, ErrorCode},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use std::time::Duration;
use subtle::ConstantTimeEq;
use tokio::sync::{Mutex, Semaphore};
use tokio_util::sync::CancellationToken;
use url::{Host, Url};

const TTL: Millis = 60_000;
const RETRY: Duration = Duration::from_secs(2);
type Key = (PersonId, String);

#[derive(Clone)]
pub(super) struct Hooks {
    hosts: Arc<BTreeSet<String>>,
    leases: Arc<Mutex<BTreeMap<Key, Lease>>>,
    verification: Arc<Semaphore>,
}

impl Hooks {
    pub fn new(hosts: String) -> Self {
        Self {
            hosts: Arc::new(
                hosts
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_ascii_lowercase)
                    .collect(),
            ),
            leases: Arc::default(),
            verification: Arc::new(Semaphore::new(1)),
        }
    }

    pub fn enabled(&self) -> bool {
        !self.hosts.is_empty()
    }
}

#[derive(Clone)]
struct Lease {
    id: String,
    stop: CancellationToken,
    credential: Credential,
    until: Millis,
    secret: Vec<u8>,
    cursor: String,
    max_age_ms: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Options {
    delivery: Delivery,
    ttl_ms: Option<u64>,
}

#[derive(Deserialize)]
struct Delivery {
    url: String,
    #[serde(rename = "type")]
    kind: Option<String>,
    secret: Option<String>,
}

fn callback_url(raw: &str, hosts: &BTreeSet<String>) -> Option<Url> {
    let url = Url::parse(raw).ok()?;
    let Some(Host::Domain(host)) = url.host() else {
        return None;
    };
    (url.scheme() == "https"
        && url.port_or_known_default() == Some(443)
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
        && hosts.contains(host))
    .then_some(url)
}

fn public_ipv4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(a == 0
        || a == 10
        || a == 127
        || a >= 224
        || a == 100 && (64..=127).contains(&b)
        || a == 169 && b == 254
        || a == 172 && (16..=31).contains(&b)
        || a == 192 && (b == 168 || b == 0 && matches!(c, 0 | 2) || b == 88 && c == 99)
        || a == 198 && (b == 18 || b == 19 || b == 51 && c == 100)
        || a == 203 && b == 0 && c == 113)
}

fn secret(raw: &str) -> Option<Vec<u8>> {
    let decoded = STANDARD.decode(raw.strip_prefix("whsec_")?).ok()?;
    (24..=64).contains(&decoded.len()).then_some(decoded)
}

fn subscription_id(key: &Key) -> String {
    let identity = json!([key.0.0, key.1, super::NAME, {}]).to_string();
    format!("sub_{:x}", Sha256::digest(identity))
}

fn signature(secret: &[u8], id: &str, seconds: i64, body: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret).expect("HMAC permits any key size");
    mac.update(format!("{id}.{seconds}.").as_bytes());
    mac.update(body.as_bytes());
    format!("v1,{}", STANDARD.encode(mac.finalize().into_bytes()))
}

async fn post(
    url: &Url,
    lease_id: &str,
    secret: &[u8],
    id: &str,
    body: Value,
) -> Option<reqwest::Response> {
    let host = url.host_str()?;
    let ip = tokio::time::timeout(Duration::from_secs(3), tokio::net::lookup_host((host, 443)))
        .await
        .ok()?
        .ok()?
        .find(|addr| matches!(addr.ip(), IpAddr::V4(ip) if public_ipv4(ip)))?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .resolve(host, ip)
        .timeout(Duration::from_secs(4))
        .build()
        .ok()?;
    let timestamp = chrono::Utc::now().timestamp();
    let body = body.to_string();
    let response = client
        .post(url.clone())
        .header("content-type", "application/json")
        .header("webhook-id", id)
        .header("webhook-timestamp", timestamp.to_string())
        .header("x-mcp-subscription-id", lease_id)
        .header("webhook-signature", signature(secret, id, timestamp, &body))
        .body(body)
        .send()
        .await
        .ok()?;
    response.status().is_success().then_some(response)
}

async fn verify(url: &Url, id: &str, secret: &[u8]) -> bool {
    let challenge = new_id();
    let Some(mut response) = post(
        url,
        id,
        secret,
        &new_id(),
        json!({"type":"verification","challenge":challenge}),
    )
    .await
    else {
        return false;
    };
    let mut bytes = Vec::new();
    while let Ok(Some(chunk)) = response.chunk().await {
        if bytes.len() + chunk.len() > 1024 {
            return false;
        }
        bytes.extend(chunk);
    }
    serde_json::from_slice::<Value>(&bytes)
        .ok()
        .and_then(|v| {
            v["challenge"]
                .as_str()
                .map(|echo| echo.as_bytes().ct_eq(challenge.as_bytes()).into())
        })
        .unwrap_or(false)
}

impl ExManager {
    pub(super) async fn webhook(
        &self,
        who: PersonId,
        credential: Credential,
        sub: Subscription,
        request: CustomRequest,
    ) -> Result<CustomResult, ErrorData> {
        let hooks = &self.events.hooks;
        if !hooks.enabled() {
            return Err(ErrorData::new(
                ErrorCode(-32026),
                "Webhook delivery is not configured",
                None,
            ));
        }
        let options: Options = request
            .params_as()
            .ok()
            .flatten()
            .ok_or_else(|| ErrorData::invalid_params("Invalid delivery settings", None))?;
        let url = callback_url(&options.delivery.url, &hooks.hosts).ok_or_else(forbidden)?;
        let key = (who.clone(), url.to_string());
        if request.method == "events/unsubscribe" {
            let lease =
                hooks.leases.lock().await.remove(&key).ok_or_else(|| {
                    ErrorData::new(ErrorCode(-32023), "Unknown subscription", None)
                })?;
            lease.stop.cancel();
            return Ok(complete(json!({"resultType":"complete"})));
        }

        let secret = options
            .delivery
            .secret
            .as_deref()
            .and_then(secret)
            .filter(|_| options.delivery.kind.as_deref() == Some("webhook"))
            .ok_or_else(|| {
                ErrorData::invalid_params(
                    "Expected webhook delivery and a Standard Webhooks secret",
                    None,
                )
            })?;
        let ttl = options.ttl_ms.unwrap_or(TTL as u64).min(TTL as u64) as Millis;
        if ttl == 0 {
            return Err(ErrorData::invalid_params("ttlMs must be positive", None));
        }
        // Serialize registration and verification, not event delivery. This
        // bounds callback probes and prevents duplicate workers for one key.
        let _slot = hooks.verification.try_acquire().map_err(|_| overloaded())?;
        let now = (self.now)();
        let prior = {
            let mut leases = hooks.leases.lock().await;
            leases.retain(|_, lease| !lease.stop.is_cancelled() && lease.until > now);
            if !leases.contains_key(&key) && leases.len() >= 64 {
                return Err(overloaded());
            }
            leases.get(&key).cloned()
        };
        let id = subscription_id(&key);
        if prior.as_ref().is_none_or(|lease| lease.secret != secret)
            && !verify(&url, &id, &secret).await
        {
            return Err(ErrorData::new(
                ErrorCode(-32027),
                "Callback verification failed",
                Some(json!({"reason":"challenge_failed"})),
            ));
        }

        // A refresh never rewinds a live worker. After restart the supplied
        // cursor is tried, or the client is told about the gap.
        let mut leases = hooks.leases.lock().await;
        let prior = leases.get(&key);
        let cursor = prior
            .map(|lease| lease.cursor.as_str())
            .or(sub.cursor.as_deref());
        let Page {
            cursor: head,
            resume,
            truncated,
            events,
            ..
        } = self.event_page(&who, cursor, sub.max_age_ms, 1).await?;
        let cursor = if events.is_empty() { head } else { resume };
        let until = (self.now)().saturating_add(ttl);
        let stop = prior.map_or_else(
            || self.events.stop.child_token(),
            |lease| lease.stop.clone(),
        );
        let start = prior.is_none();
        leases.insert(
            key.clone(),
            Lease {
                id: id.clone(),
                stop: stop.clone(),
                credential,
                until,
                secret,
                cursor: cursor.clone(),
                max_age_ms: sub.max_age_ms,
            },
        );
        drop(leases);
        if start {
            let server = self.clone();
            tokio::spawn(async move { server.deliver(key, url, stop).await });
        }
        Ok(complete(
            json!({"resultType":"complete","id":id,"refreshBefore":timestamp(until),
            "cursor":cursor,"truncated":truncated}),
        ))
    }

    async fn deliver(&self, key: Key, url: Url, stop: CancellationToken) {
        let hooks = &self.events.hooks;
        let who = &key.0;
        let mut pending = (String::new(), String::new());
        loop {
            tokio::select! {
                _ = stop.cancelled() => break,
                _ = tokio::time::sleep(RETRY) => {}
            }
            let Some(lease) = hooks.leases.lock().await.get(&key).cloned() else {
                break;
            };
            if lease.until <= (self.now)() || !self.still_authorized(who, &lease.credential).await {
                let mut leases = hooks.leases.lock().await;
                if leases
                    .get(&key)
                    .is_some_and(|latest| latest.until == lease.until)
                {
                    leases.remove(&key);
                    stop.cancel();
                    break;
                }
                continue;
            }
            let Ok(page) = self
                .event_page(who, Some(&lease.cursor), lease.max_age_ms, 1)
                .await
            else {
                continue;
            };
            let (record, next) = if page.truncated {
                (
                    Some(json!({"type":"gap","cursor":page.resume})),
                    page.resume,
                )
            } else {
                (page.events.into_iter().next(), page.cursor)
            };
            if let Some(body) = record {
                let event = body["eventId"].as_str().unwrap_or(&next);
                if pending.0 != event {
                    pending = (event.to_owned(), format!("msg_{}", new_id()));
                }
                let result = tokio::select! {
                    _ = stop.cancelled() => break,
                    result = post(&url, &lease.id, &lease.secret, &pending.1, body) => result,
                };
                if result.is_none() {
                    continue;
                }
            }
            let mut leases = hooks.leases.lock().await;
            if let Some(latest) = leases.get_mut(&key)
                && latest.id == lease.id
                && latest.cursor == lease.cursor
            {
                latest.cursor = next;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn webhooks_require_checked_https_and_standard_secrets() {
        let hosts = BTreeSet::from(["example.test".into()]);
        assert!(callback_url("https://example.test/events?token=invented", &hosts).is_some());
        for url in [
            "http://example.test",
            "https://example.test:444",
            "https://a@example.test",
            "https://example.test.evil.test",
            "https://127.0.0.1",
            "https://example.test/#other",
        ] {
            assert!(callback_url(url, &hosts).is_none());
        }
        for ip in [
            "127.0.0.1",
            "169.254.169.254",
            "10.0.0.1",
            "100.64.0.1",
            "192.168.0.1",
            "224.1.1.1",
        ] {
            assert!(!public_ipv4(ip.parse().unwrap()));
        }
        assert!(public_ipv4(Ipv4Addr::new(8, 8, 8, 8)));
        assert!(secret("whsec_YQ==").is_none());
        let key = (
            PersonId("test-a".into()),
            "https://example.test/hook".into(),
        );
        assert_eq!(subscription_id(&key), subscription_id(&key));
        assert_ne!(
            subscription_id(&key),
            subscription_id(&(PersonId("test-b".into()), key.1.clone()))
        );
        let raw = format!("whsec_{}", STANDARD.encode([1; 32]));
        let key = secret(&raw).unwrap();
        assert_eq!(
            signature(&key, "example", 42, "{}"),
            "v1,UZWT5xV5dPy+oeCu5IMdi3fsu9zw4qe8YO5jUZvH0X4="
        );
    }
}
