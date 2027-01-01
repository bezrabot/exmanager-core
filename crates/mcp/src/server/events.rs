//! The MCP Events extension runs on the same authenticated transport as tools.

mod feed;
mod webhooks;

use super::{ExManager, caller, new_id};
use exmanager_core::{Millis, people::PersonId};
use feed::{Feed, Page};
use rmcp::ErrorData;
use rmcp::model::{CustomNotification, CustomRequest, CustomResult, ErrorCode, ServerNotification};
use rmcp::service::{RequestContext, RoleServer};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Mutex, Semaphore};
use tokio_util::sync::CancellationToken;

pub(super) const EXTENSION: &str = "io.modelcontextprotocol/events";
const NAME: &str = "matter.changed";
const NEXT_POLL: u64 = 5_000;
const KEEP_FEED: Millis = 3_600_000;

#[derive(Clone)]
pub(super) struct Credential(pub http::HeaderMap);

#[derive(Clone)]
pub(super) struct Events {
    feeds: Arc<Mutex<BTreeMap<PersonId, Feed>>>,
    // Long-lived streams are independent from rmcp's ordinary request processing.
    streams: Arc<Semaphore>,
    hooks: webhooks::Hooks,
    stop: CancellationToken,
}

impl Events {
    pub fn new(stop: CancellationToken, hosts: String) -> Self {
        Self {
            feeds: Arc::default(),
            streams: Arc::new(Semaphore::new(64)),
            hooks: webhooks::Hooks::new(hosts),
            stop,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Subscription {
    name: String,
    #[serde(default)]
    arguments: BTreeMap<String, Value>,
    cursor: Option<String>,
    max_events: Option<usize>,
    max_age_ms: Option<u64>,
    heartbeat_ms: Option<u64>,
}

fn timestamp(now: Millis) -> String {
    chrono::DateTime::from_timestamp_millis(now)
        .unwrap_or_default()
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn forbidden() -> ErrorData {
    ErrorData::new(ErrorCode(-32024), "Forbidden", None)
}

fn overloaded() -> ErrorData {
    ErrorData::new(
        ErrorCode(-32025),
        "Event capacity reached; retry later",
        None,
    )
}

fn complete(result: Value) -> CustomResult {
    CustomResult(result)
}

impl ExManager {
    async fn still_authorized(&self, who: &PersonId, credential: &Credential) -> bool {
        let Some(callers) = self.callers.clone() else {
            return false;
        };
        let headers = credential.0.clone();
        let who = who.clone();
        tokio::task::spawn_blocking(move || callers.who(&headers).as_ref() == Some(&who))
            .await
            .unwrap_or(false)
    }

    async fn event_page(
        &self,
        who: &PersonId,
        cursor: Option<&str>,
        max_age: Option<u64>,
        limit: usize,
    ) -> Result<Page, ErrorData> {
        // Hold the adapter lock across sampling so an older observation cannot
        // overwrite a newer one. File locks never take this lock in reverse.
        let mut feeds = self.events.feeds.lock().await;
        let now = (self.now)();
        feeds.retain(|_, feed| now.saturating_sub(feed.touched) < KEEP_FEED);
        if !feeds.contains_key(who) && feeds.len() >= 128 {
            return Err(overloaded());
        }
        let files = self.files.clone();
        let person = who.clone();
        let observed = tokio::task::spawn_blocking(move || {
            files.load(&person).map(|book| {
                feed::snapshot(&book.book.matters, &person, book.answered_occasions(), now)
            })
        })
        .await
        .map_err(|_| ErrorData::internal_error("Event source unavailable", None))?
        .map_err(|_| ErrorData::internal_error("Event source unavailable", None))?;

        let feed = match feeds.entry(who.clone()) {
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert(Feed::new(new_id(), observed, now))
            }
            std::collections::btree_map::Entry::Occupied(entry) => {
                let feed = entry.into_mut();
                feed.observe(observed, now);
                feed
            }
        };
        Ok(feed.page(cursor, max_age, limit, now))
    }

    pub(super) async fn events_request(
        &self,
        request: CustomRequest,
        context: RequestContext<RoleServer>,
    ) -> Result<CustomResult, ErrorData> {
        let Some(parts) = context.extensions.get::<http::request::Parts>() else {
            return Err(forbidden());
        };
        let who = caller(parts)?;
        if context
            .protocol_version()
            .is_none_or(|v| v < rmcp::model::ProtocolVersion::V_2026_07_28)
        {
            return Err(ErrorData::new(
                ErrorCode::METHOD_NOT_FOUND,
                request.method,
                None,
            ));
        }

        if request.method == "events/list" {
            if request
                .params
                .as_ref()
                .and_then(|p| p.get("cursor"))
                .is_some_and(|c| !c.is_null())
            {
                return Err(ErrorData::invalid_params("Unknown event list cursor", None));
            }
            let mut delivery = vec!["poll", "push"];
            if self.events.hooks.enabled() {
                delivery.push("webhook");
            }
            return Ok(complete(json!({"resultType":"complete", "events":[{
                "name": NAME, "title": "Matter updates", "delivery": delivery,
                "description": "A matter becomes visible, is due today (UTC), or records an answer.",
                "inputSchema":{"type":"object","properties":{},"additionalProperties":false},
                "payloadSchema":{"type":"object","properties":{
                    "id":{"type":"string"},
                    "reason":{"type":"string","enum":["new_matter","due_today","answered"]}
                },"required":["id","reason"],"additionalProperties":false}
            }]})));
        }
        if !matches!(
            request.method.as_str(),
            "events/poll" | "events/stream" | "events/subscribe" | "events/unsubscribe"
        ) {
            return Err(ErrorData::new(
                ErrorCode::METHOD_NOT_FOUND,
                request.method,
                None,
            ));
        }
        let sub: Subscription = request
            .params_as()
            .ok()
            .flatten()
            .ok_or_else(|| ErrorData::invalid_params("Invalid event subscription", None))?;
        let mut names = parts.headers.get_all("mcp-name").iter();
        if names.next().and_then(|v| v.to_str().ok()) != Some(sub.name.as_str())
            || names.next().is_some()
        {
            return Err(ErrorData::new(
                ErrorCode(-32020),
                "Mcp-Name must match the event name",
                None,
            ));
        }
        if !sub.arguments.is_empty() || sub.max_events == Some(0) {
            return Err(ErrorData::invalid_params(
                "No arguments are supported; maxEvents must be positive",
                None,
            ));
        }
        if sub.name != NAME {
            return Err(ErrorData::new(
                ErrorCode(-32023),
                "Unknown event type",
                None,
            ));
        }
        if request.method == "events/poll" {
            let page = self
                .event_page(
                    &who,
                    sub.cursor.as_deref(),
                    sub.max_age_ms,
                    sub.max_events.unwrap_or(50).min(100),
                )
                .await?;
            return Ok(complete(
                json!({"resultType":"complete", "events":page.events,
                "cursor":page.cursor,"truncated":page.truncated,"hasMore":page.more,"nextPollMs":NEXT_POLL}),
            ));
        }

        let credential = parts
            .extensions
            .get::<Credential>()
            .ok_or_else(forbidden)?
            .clone();
        match request.method.as_str() {
            "events/stream" => self.stream(who, credential, sub, context).await,
            _ => self.webhook(who, credential, sub, request).await,
        }
    }

    async fn stream(
        &self,
        who: PersonId,
        credential: Credential,
        sub: Subscription,
        context: RequestContext<RoleServer>,
    ) -> Result<CustomResult, ErrorData> {
        let _slot = self
            .events
            .streams
            .try_acquire()
            .map_err(|_| overloaded())?;
        let mut page = self
            .event_page(&who, sub.cursor.as_deref(), sub.max_age_ms, 50)
            .await?;
        let heartbeat = sub
            .heartbeat_ms
            .unwrap_or(NEXT_POLL)
            .clamp(1_000, NEXT_POLL);
        let mut ticks = tokio::time::interval(Duration::from_millis(heartbeat));
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        ticks.tick().await;
        let meta = json!({"io.modelcontextprotocol/subscriptionId":context.id});
        let send = |name, mut params: Value| {
            params["_meta"] = meta.clone();
            context
                .peer
                .send_notification(ServerNotification::CustomNotification(
                    CustomNotification::new(name, Some(params)),
                ))
        };
        let active =
            json!({"cursor":page.resume,"truncated":page.truncated,"heartbeatMs":heartbeat});
        if send("notifications/events/active", active).await.is_ok() {
            loop {
                // A failed send is the disconnect signal on Streamable HTTP.
                for event in page.events.drain(..) {
                    if send("notifications/events/event", event).await.is_err() {
                        return Ok(complete(json!({"resultType":"complete","_meta":meta})));
                    }
                }
                let cursor = page.cursor;
                if !page.more {
                    tokio::select! {
                        _ = context.ct.cancelled() => break,
                        _ = self.events.stop.cancelled() => break,
                        _ = ticks.tick() => {}
                    }
                }
                if !self.still_authorized(&who, &credential).await {
                    let _ = send(
                        "notifications/events/terminated",
                        json!({"error":{"code":-32024,"message":"Forbidden"}}),
                    )
                    .await;
                    break;
                }
                page = match self
                    .event_page(&who, Some(&cursor), sub.max_age_ms, 50)
                    .await
                {
                    Ok(page) => page,
                    Err(error) => {
                        if send("notifications/events/error", json!({"error":error}))
                            .await
                            .is_err()
                        {
                            break;
                        }
                        page = Page {
                            events: vec![],
                            resume: cursor.clone(),
                            cursor,
                            truncated: false,
                            more: false,
                        };
                        continue;
                    }
                };
                if page.truncated
                    && send(
                        "notifications/events/active",
                        json!({"cursor":page.resume,"truncated":true,"heartbeatMs":heartbeat}),
                    )
                    .await
                    .is_err()
                {
                    break;
                }
                if page.events.is_empty()
                    && send(
                        "notifications/events/heartbeat",
                        json!({"cursor":page.cursor}),
                    )
                    .await
                    .is_err()
                {
                    break;
                }
            }
        }
        Ok(complete(json!({"resultType":"complete","_meta":meta})))
    }
}
