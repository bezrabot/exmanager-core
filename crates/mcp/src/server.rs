//! The imperative shell: MCP tools over HTTP. Each tool finds out who calls,
//! asks the pure functions in [`crate::book`] and [`crate::views`], and keeps
//! the book and the way back in the authorized file folders.

use crate::book::{self, Book, Change, Edit, NewMatter, Refusal};
use crate::callers::{Callers, OAuth};
use crate::files::{Files, OccasionAction, Opened};
use crate::oauth::{self, SCOPE};
use crate::views::{self, Filter};
use axum::extract::{Request, State};
use axum::middleware::{Next, from_fn_with_state};
use axum::response::{IntoResponse, Response};
use exmanager_core::occasions::AgentId;
use exmanager_core::people::PersonId;
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::tool::Extension;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{
    CallToolResult, ContentBlock, Implementation, ListToolsResult, MetaObject,
    PaginatedRequestParams, ServerCapabilities, ServerConfig,
};
use rmcp::service::{RequestContext, RoleServer};
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use rmcp::{ErrorData, ServerHandler, schemars, tool, tool_handler, tool_router};
use serde::Deserialize;
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

/// The person the gate let in, put into the request by [`gate`].
#[derive(Clone, Debug)]
struct Caller(PersonId);

#[derive(Clone)]
pub struct ExManager {
    files: Files,
    tool_router: ToolRouter<Self>,
    callers: Option<Arc<dyn Callers>>,
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub struct ListArgs {
    /// Only the matters directly within this matter id.
    pub within: Option<String>,
    /// Include done and dropped matters.
    #[serde(default)]
    pub all_states: bool,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct IdArgs {
    pub id: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct AddArgs {
    /// The result, in the person's words.
    pub title: String,
    /// The matter it lies within.
    pub within: Option<String>,
    /// Due date, milliseconds since 1970 UTC.
    pub due: Option<i64>,
    /// `person:ID` or `group:ID`; the caller when absent.
    pub doer: Option<String>,
    /// `person:ID` or `group:ID`; the caller when absent.
    pub needed_by: Option<String>,
    /// Link to the message or call it came from.
    pub source: Option<String>,
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub struct ChangeArgs {
    pub id: String,
    /// Refuse the write unless this revision from read_matter is still current.
    pub if_revision: Option<String>,
    pub title: Option<String>,
    /// New due date, milliseconds since 1970 UTC.
    pub due: Option<i64>,
    #[serde(default)]
    pub clear_due: bool,
    /// `open`, `done` (close it) or `dropped`.
    pub state: Option<String>,
    /// Move it within this matter.
    pub move_to: Option<String>,
    /// Move it to the top.
    #[serde(default)]
    pub move_to_top: bool,
    /// Person ids who may see it too; only its watcher shares.
    #[serde(default)]
    pub share_with: Vec<String>,
    #[serde(default)]
    pub unshare: Vec<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SplitArgs {
    pub id: String,
    /// Titles of the steps that will lie within it.
    pub steps: Vec<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SearchArgs {
    /// Words that must all occur in the title or source.
    pub text: String,
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub struct FindsArgs {
    /// Answer this find; without it the waiting finds are listed.
    pub answer: Option<String>,
    /// The person's yes (true) or no (false) to `answer`.
    pub yes: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct OccasionArgs {
    /// A visible matter and the stable reason for writing.
    id: String,
    reason: String,
    /// `claim`, `said`, or `answered`.
    action: String,
    /// A stable id for this agent; required for claim and said.
    agent: Option<String>,
    /// The addressee for said, or the person who replied for answered.
    to: Option<String>,
    /// The exact message or reply already received; this tool sends nothing.
    text: Option<String>,
}

impl OccasionArgs {
    fn action(&self) -> Result<OccasionAction, Refusal> {
        let invalid = || {
            Refusal::Invalid("give a reason and use claim with agent, said with agent/to/text, or answered with to/text".into())
        };
        if self.reason.trim().is_empty() {
            return Err(invalid());
        }
        let nonempty = |text: &Option<String>| text.clone().filter(|s| !s.trim().is_empty());
        match (
            self.action.as_str(),
            nonempty(&self.agent),
            nonempty(&self.to),
            nonempty(&self.text),
        ) {
            ("claim", Some(agent), None, None) => Ok(OccasionAction::Claim(AgentId(agent))),
            ("said", Some(agent), Some(to), Some(text)) => {
                Ok(OccasionAction::Said(AgentId(agent), PersonId(to), text))
            }
            ("answered", None, Some(from), Some(text)) => {
                Ok(OccasionAction::Answered(PersonId(from), text))
            }
            _ => Err(invalid()),
        }
    }
}

fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

fn caller(parts: &http::request::Parts) -> Result<PersonId, ErrorData> {
    parts
        .extensions
        .get::<Caller>()
        .map(|caller| caller.0.clone())
        .ok_or_else(|| ErrorData::invalid_request("unknown caller", None))
}

impl ExManager {
    pub fn new(files: Files) -> Self {
        Self {
            files,
            tool_router: Self::tool_router(),
            callers: None,
        }
    }

    /// Lets the `invite_another_app` tool make sign-in links.
    pub fn with_callers(mut self, callers: Arc<dyn Callers>) -> Self {
        self.callers = Some(callers);
        self
    }

    async fn with_book(
        &self,
        parts: &http::request::Parts,
        run: impl FnOnce(&mut Opened<'_>, &PersonId) -> Result<serde_json::Value, Refusal>
        + Send
        + 'static,
    ) -> Result<CallToolResult, ErrorData> {
        let who = caller(parts)?;
        let files = self.files.clone();
        tokio::task::spawn_blocking(move || match files.load(&who) {
            Ok(mut opened) => {
                let result = run(&mut opened, &who);
                answer(result, views::hint(&opened.book, &who), opened.warnings)
            }
            Err(error) => answer(Err(error), None, vec![]),
        })
        .await
        .map_err(|_| ErrorData::internal_error("file operation interrupted; reload", None))
    }

    async fn read(
        &self,
        parts: &http::request::Parts,
        look: impl FnOnce(&Book, &PersonId) -> Result<serde_json::Value, Refusal> + Send + 'static,
    ) -> Result<CallToolResult, ErrorData> {
        self.with_book(parts, move |opened, who| look(&opened.book, who))
            .await
    }

    async fn write(
        &self,
        parts: &http::request::Parts,
        decide: impl FnOnce(&Book, &PersonId) -> Result<Edit, Refusal> + Send + 'static,
    ) -> Result<CallToolResult, ErrorData> {
        self.with_book(parts, move |opened, who| {
            let edit = decide(&opened.book, who)?;
            write_answer(opened, who, edit)
        })
        .await
    }
}

fn write_answer(
    opened: &mut Opened<'_>,
    who: &PersonId,
    edit: Edit,
) -> Result<serde_json::Value, Refusal> {
    opened.write(&edit)?;
    let changed: Vec<_> = edit
        .matters
        .iter()
        .map(|(_, after)| views::view(&opened.book, who, after))
        .collect();
    let mut warnings = edit.warnings;
    warnings.extend(changed.iter().filter_map(|matter| matter.warning.clone()));
    Ok(serde_json::json!({ "changed": changed, "warnings": warnings }))
}

fn answer(
    result: Result<serde_json::Value, Refusal>,
    hint: Option<String>,
    warnings: Vec<String>,
) -> CallToolResult {
    let (text, error) = match result {
        Ok(value) => (value.to_string(), false),
        Err(refusal) => (refusal.to_string(), true),
    };
    let mut content = vec![ContentBlock::text(text)];
    content.extend(hint.map(ContentBlock::text));
    content.extend(warnings.into_iter().map(ContentBlock::text));
    if error {
        CallToolResult::error(content)
    } else {
        CallToolResult::success(content)
    }
}

fn json<T: serde::Serialize>(value: T) -> serde_json::Value {
    serde_json::to_value(value).unwrap_or(serde_json::Value::Null)
}

#[tool_router]
impl ExManager {
    #[tool(
        description = "List the matters the person may see: open ones, or all with all_states; within one matter if given."
    )]
    async fn list_matters(
        &self,
        Parameters(args): Parameters<ListArgs>,
        Extension(parts): Extension<http::request::Parts>,
    ) -> Result<CallToolResult, ErrorData> {
        let filter = Filter {
            within: args.within,
            all_states: args.all_states,
        };
        self.read(&parts, move |book, who| {
            let matters = views::list(book, who, &filter)?;
            Ok(serde_json::json!({ "count": matters.len(), "matters": matters }))
        })
        .await
    }

    #[tool(description = "Read one matter with its path, sub-matter count, roles and source.")]
    async fn read_matter(
        &self,
        Parameters(args): Parameters<IdArgs>,
        Extension(parts): Extension<http::request::Parts>,
    ) -> Result<CallToolResult, ErrorData> {
        self.with_book(&parts, move |opened, who| {
            let matter = book::find_visible(&opened.book, who, &args.id)?;
            let mut value = json(views::view(&opened.book, who, matter));
            value["revision"] = json(opened.revision(&args.id)?);
            Ok(value)
        })
        .await
    }

    #[tool(description = "Add a matter. It is private to the person until they share it.")]
    async fn add_matter(
        &self,
        Parameters(args): Parameters<AddArgs>,
        Extension(parts): Extension<http::request::Parts>,
    ) -> Result<CallToolResult, ErrorData> {
        let new = NewMatter {
            title: args.title,
            within: args.within,
            due: args.due,
            doer: args.doer.as_deref().map(views::parse_party),
            needed_by: args.needed_by.as_deref().map(views::parse_party),
            source: args.source,
        };
        self.write(&parts, move |book, who| book::add(book, who, new_id(), new))
            .await
    }

    #[tool(
        description = "Change one matter: title, due date, state (done closes it), move it, share or unshare it."
    )]
    async fn change_matter(
        &self,
        Parameters(args): Parameters<ChangeArgs>,
        Extension(parts): Extension<http::request::Parts>,
    ) -> Result<CallToolResult, ErrorData> {
        let change = |args: ChangeArgs| -> Result<Change, Refusal> {
            Ok(Change {
                title: args.title,
                due: if args.clear_due {
                    Some(None)
                } else {
                    args.due.map(Some)
                },
                state: args.state.as_deref().map(views::parse_state).transpose()?,
                within: if args.move_to_top {
                    Some(None)
                } else {
                    args.move_to.map(Some)
                },
                share_with: args.share_with.into_iter().map(PersonId).collect(),
                unshare: args.unshare.into_iter().map(PersonId).collect(),
            })
        };
        let id = args.id.clone();
        self.with_book(&parts, move |opened, who| {
            if let Some(expected) = &args.if_revision
                && &opened.revision(&id)? != expected
            {
                return Err(Refusal::Invalid(
                    "Conflict: changed on disk; reload before writing".into(),
                ));
            }
            let edit = book::change(&opened.book, who, &id, change(args)?)?;
            write_answer(opened, who, edit)
        })
        .await
    }

    #[tool(description = "Split a matter into steps that lie within it.")]
    async fn split_matter(
        &self,
        Parameters(args): Parameters<SplitArgs>,
        Extension(parts): Extension<http::request::Parts>,
    ) -> Result<CallToolResult, ErrorData> {
        let steps = args
            .steps
            .into_iter()
            .map(|title| (new_id(), title))
            .collect();
        self.write(&parts, move |book, who| {
            book::split(book, who, &args.id, steps)
        })
        .await
    }

    #[tool(
        description = "Take back the person's last change, if nobody changed those matters since."
    )]
    async fn undo_last(
        &self,
        Extension(parts): Extension<http::request::Parts>,
    ) -> Result<CallToolResult, ErrorData> {
        self.with_book(&parts, |opened, who| {
            let ids = opened.undo()?;
            let changed: Vec<_> = ids
                .iter()
                .filter_map(|id| book::find_visible(&opened.book, who, id).ok())
                .map(|matter| views::view(&opened.book, who, matter))
                .collect();
            Ok(serde_json::json!({ "undone": changed }))
        })
        .await
    }

    #[tool(
        description = "Coordinate a reason to write among this person's agents. Claim for a visible matter; record what was already said or answered. This tool never sends, shares, or grants consent to send."
    )]
    async fn occasion(
        &self,
        Parameters(args): Parameters<OccasionArgs>,
        Extension(parts): Extension<http::request::Parts>,
    ) -> Result<CallToolResult, ErrorData> {
        let now = chrono::Utc::now().timestamp_millis();
        self.with_book(&parts, move |opened, _| {
            let action = args.action()?;
            opened.occasion(&args.id, args.reason, action, now)
        })
        .await
    }

    #[tool(
        description = "Make a one-time sign-in link so the person can connect one more app \
        (a second AI assistant, another device) to their own ExManager. The link is for \
        THEM ONLY: show it to this person alone, never put it in a shared place, a file, \
        another tool or a message to anyone else, and tell them it works once for an hour."
    )]
    async fn invite_another_app(
        &self,
        Extension(parts): Extension<http::request::Parts>,
    ) -> Result<CallToolResult, ErrorData> {
        let who = caller(&parts)?;
        let callers = self.callers.clone();
        let link = tokio::task::spawn_blocking(move || callers?.invite_self(&who))
            .await
            .ok()
            .flatten();
        Ok(match link {
            Some(link) => CallToolResult::success(vec![ContentBlock::text(
                serde_json::json!({ "link": link, "valid_for_seconds": 3600 }).to_string(),
            )]),
            None => CallToolResult::error(vec![ContentBlock::text(
                "A sign-in link cannot be made now. Ask the administrator.",
            )]),
        })
    }

    #[tool(description = "The people the person meets: their groups and the matters they see.")]
    async fn people(
        &self,
        Extension(parts): Extension<http::request::Parts>,
    ) -> Result<CallToolResult, ErrorData> {
        self.read(&parts, move |book, who| Ok(json(views::people(book, who))))
            .await
    }

    #[tool(description = "Find matters by words in their title or source.")]
    async fn search(
        &self,
        Parameters(args): Parameters<SearchArgs>,
        Extension(parts): Extension<http::request::Parts>,
    ) -> Result<CallToolResult, ErrorData> {
        self.read(&parts, move |book, who| {
            let matters = views::search(book, who, &args.text);
            Ok(serde_json::json!({ "count": matters.len(), "matters": matters }))
        })
        .await
    }

    #[tool(
        description = "What was found and waits for the person's yes; give answer and yes to record their answer. A yes makes a matter."
    )]
    async fn finds(
        &self,
        Parameters(args): Parameters<FindsArgs>,
        Extension(parts): Extension<http::request::Parts>,
    ) -> Result<CallToolResult, ErrorData> {
        match (args.answer, args.yes) {
            (Some(id), Some(yes)) => {
                self.write(&parts, move |book, who| {
                    book::answer_find(book, who, &id, yes, new_id())
                })
                .await
            }
            (None, None) => {
                self.read(&parts, move |book, who| Ok(json(views::finds(book, who))))
                    .await
            }
            _ => {
                self.read(&parts, move |_, _| {
                    Err(Refusal::Invalid(
                        "give both answer and yes, or neither".into(),
                    ))
                })
                .await
            }
        }
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for ExManager {
    async fn list_tools(
        &self,
        request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        rmcp::handler::server::common::reject_cursor(request.as_ref())?;
        let mut tools = self.tool_router.list_all();
        for tool in &mut tools {
            tool.meta
                .get_or_insert_with(|| MetaObject(serde_json::Map::new()))
                .0
                .insert(
                    "securitySchemes".into(),
                    serde_json::json!([{"type":"oauth2","scopes":[SCOPE]}]),
                );
        }
        let supports_cache_hints = context
            .protocol_version()
            .is_some_and(|version| version >= rmcp::model::ProtocolVersion::V_2026_07_28);
        Ok(ListToolsResult {
            result_type: Some(rmcp::model::ResultType::COMPLETE),
            tools,
            meta: None,
            next_cursor: None,
            ttl_ms: supports_cache_hints.then_some(0),
            cache_scope: supports_cache_hints.then_some(rmcp::model::CacheScope::Public),
        })
    }

    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("exmanager", env!("CARGO_PKG_VERSION")))
            .with_instructions(
                "ExManager keeps the person's matters: who does what for whom and by when. \
                 Ask the person before answering a find.",
            )
    }
}

/// Lets a request in only when [`Callers`] knows who sends it.
async fn gate(
    State((callers, challenge)): State<(Arc<dyn Callers>, http::HeaderValue)>,
    mut request: Request,
    next: Next,
) -> Response {
    let authorization = request.headers().contains_key(http::header::AUTHORIZATION);
    let headers = request.headers().clone();
    let person = tokio::task::spawn_blocking(move || callers.who(&headers))
        .await
        .ok()
        .flatten();
    match person {
        Some(person) => {
            request.headers_mut().remove(http::header::AUTHORIZATION);
            request.headers_mut().remove(http::header::COOKIE);
            request.extensions_mut().insert(Caller(person));
            next.run(request).await
        }
        None => {
            let challenge = if authorization {
                http::HeaderValue::from_str(&format!(
                    "{}, error=\"invalid_token\"",
                    challenge.to_str().unwrap_or("Bearer"),
                ))
                .unwrap_or(challenge)
            } else {
                challenge
            };
            (
                http::StatusCode::UNAUTHORIZED,
                [(http::header::WWW_AUTHENTICATE, challenge)],
            )
                .into_response()
        }
    }
}

/// Serve `/mcp` on `listener` until `stop` is cancelled. Both the protocol
/// 2026-07-28 and the older ones with `initialize` are answered there.
pub async fn serve(
    listener: TcpListener,
    files: Files,
    oauth: OAuth,
    stop: CancellationToken,
) -> std::io::Result<()> {
    if !listener.local_addr()?.ip().is_loopback() {
        return Err(std::io::Error::other("MCP must listen on loopback"));
    }
    let router = mcp_router(
        files,
        Arc::new(oauth.clone()),
        oauth.challenge(),
        stop.child_token(),
    )
    .merge(oauth::http::routes(oauth));
    axum::serve(listener, router)
        .with_graceful_shutdown(async move { stop.cancelled_owned().await })
        .await
}

/// Compose the protected MCP transport with a caller resolver. Tests use
/// invented callers here; the binary always uses OAuth.
pub fn mcp_router(
    files: Files,
    callers: Arc<dyn Callers>,
    challenge: http::HeaderValue,
    stop: CancellationToken,
) -> axum::Router {
    let server = ExManager::new(files).with_callers(callers.clone());
    let config = StreamableHttpServerConfig::default()
        .with_legacy_session_mode(false)
        .with_json_response(true)
        .with_sse_keep_alive(None)
        .with_cancellation_token(stop.child_token());
    let service: StreamableHttpService<ExManager, LocalSessionManager> =
        StreamableHttpService::new(move || Ok(server.clone()), Default::default(), config);
    axum::Router::new()
        .route_service("/mcp", service)
        .layer(from_fn_with_state((callers, challenge), gate))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_occasion_requires_a_reason_and_action_specific_fields() {
        let mut args = OccasionArgs {
            id: "matter".into(),
            reason: "invented due".into(),
            action: "claim".into(),
            agent: Some("inner".into()),
            to: None,
            text: None,
        };
        assert!(matches!(args.action(), Ok(OccasionAction::Claim(_))));
        args.action = "said".into();
        assert!(args.action().is_err());
        args.to = Some("person".into());
        args.text = Some("invented message".into());
        assert!(matches!(args.action(), Ok(OccasionAction::Said(..))));
        args.action = "answered".into();
        args.agent = None;
        assert!(matches!(args.action(), Ok(OccasionAction::Answered(..))));
        args.reason.clear();
        assert!(args.action().is_err());
    }
}
