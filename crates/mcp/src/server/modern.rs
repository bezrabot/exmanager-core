//! Modern-only tasks and form callbacks. Tool implementations and legacy
//! behavior stay in the shared tool router.

use super::{ExManager, answer, book, caller, new_id, views};
use crate::book::Refusal;
use exmanager_core::{Millis, matters::may_see, people::PersonId};
use rmcp::ErrorData;
use rmcp::handler::server::tool::ToolCallContext;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, CreateTaskResult,
    InputRequest, InputRequiredResult, ProtocolVersion, TaskPayload,
};
use rmcp::service::{RequestContext, RoleServer};
use rmcp::task_manager::{TaskExit, TaskManager, TaskOptions};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

const TTL: Millis = 300_000;

#[derive(Clone, Default)]
pub(super) struct Modern {
    pub tasks: TaskManager,
    jobs: Arc<Mutex<BTreeMap<String, Job>>>,
    questions: Arc<Mutex<BTreeMap<String, Question>>>,
}

type Visible = Arc<Mutex<BTreeSet<String>>>;

struct Job {
    person: PersonId,
    until: Millis,
    visible_at_search: Visible,
}

struct Question {
    person: PersonId,
    id: String,
    until: Millis,
}

fn pending_find(args: Option<&serde_json::Map<String, Value>>) -> Option<&str> {
    let args = args?;
    if args.keys().any(|key| key != "answer" && key != "yes")
        || args.get("yes").is_some_and(|v| !v.is_null())
    {
        return None;
    }
    args.get("answer")?.as_str()
}

fn decision(response: Option<&Value>) -> Result<Option<bool>, ErrorData> {
    let invalid = || ErrorData::invalid_params("Invalid confirmation response", None);
    match response.and_then(|r| r["action"].as_str()) {
        Some("decline" | "cancel") => Ok(None),
        Some("accept") => response
            .and_then(|r| r["content"]["yes"].as_bool())
            .map(Some)
            .ok_or_else(invalid),
        _ => Err(invalid()),
    }
}

fn missing_task() -> ErrorData {
    ErrorData::invalid_params("Unknown task", None)
}

fn busy() -> ErrorData {
    ErrorData::internal_error("Too much pending work; try again", None)
}

impl ExManager {
    pub(super) async fn dispatch(
        &self,
        mut request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let modern = context
            .protocol_version()
            .is_some_and(|v| v >= ProtocolVersion::V_2026_07_28);
        let caps = context.client_capabilities();
        if modern
            && request.name == "finds"
            && caps
                .as_ref()
                .and_then(|c| c.elicitation.as_ref())
                .is_some_and(|e| e.supports_form())
            && let Some(id) = pending_find(request.arguments.as_ref())
        {
            let parts = context
                .extensions
                .get::<http::request::Parts>()
                .ok_or_else(|| ErrorData::invalid_request("Unknown caller", None))?;
            let who = caller(parts)?;
            if let Some(key) = &request.request_state {
                let yes = self.take_answer(
                    &who,
                    id,
                    key,
                    request
                        .input_responses
                        .as_ref()
                        .and_then(|responses| responses.get("decision")),
                )?;
                if let Some(yes) = yes {
                    request
                        .arguments
                        .as_mut()
                        .expect("pending find has arguments")
                        .insert("yes".into(), Value::Bool(yes));
                } else {
                    return Ok(CallToolResult::success(vec![ContentBlock::text(
                        "No answer was recorded because the person did not submit the form.",
                    )])
                    .into());
                }
            } else if request.input_responses.is_none() {
                return self.question(parts, who, id.to_owned()).await;
            } else {
                return Err(ErrorData::invalid_params(
                    "Missing confirmation state",
                    None,
                ));
            }
        }
        if modern
            && request.name == "search"
            && caps.as_ref().is_some_and(|c| c.supports_tasks())
            && let Some(text) = request
                .arguments
                .as_ref()
                .and_then(|args| args.get("text"))
                .and_then(Value::as_str)
        {
            return self.search_task(&context, text.to_owned());
        }
        self.tool_router
            .call(ToolCallContext::new(self, request, context))
            .await
    }

    async fn question(
        &self,
        parts: &http::request::Parts,
        who: PersonId,
        id: String,
    ) -> Result<CallToolResponse, ErrorData> {
        let find = id.clone();
        let checked = self
            .read(parts, move |book, who| {
                book::waiting_finds(book, who)
                    .into_iter()
                    .find(|f| f.id == find)
                    .map(|f| json!(f.text))
                    .ok_or(Refusal::NotFound(find))
            })
            .await?;
        if checked.is_error == Some(true) {
            return Ok(checked.into());
        }
        let text = checked
            .content
            .first()
            .and_then(|c| c.as_text())
            .and_then(|block| serde_json::from_str::<String>(&block.text).ok())
            .ok_or_else(|| ErrorData::internal_error("Could not read the find", None))?;
        let prompt: InputRequest = serde_json::from_value(json!({
            "method":"elicitation/create", "params":{
                "mode":"form","message":format!("Создать дело по этой находке?\n\n{text}"),
                "requestedSchema":{"type":"object","properties":{
                    "yes":{"type":"boolean","title":"Создать дело"}
                },"required":["yes"]}
            }
        }))
        .map_err(|_| ErrorData::internal_error("Could not build the form", None))?;
        let key = new_id();
        let now = (self.now)();
        let mut questions = self.modern.questions.lock().map_err(|_| busy())?;
        questions.retain(|_, q| q.until > now);
        if questions.len() >= 128 {
            return Err(busy());
        }
        questions.insert(
            key.clone(),
            Question {
                person: who,
                id,
                until: now + TTL,
            },
        );
        Ok(InputRequiredResult::new(
            Some(BTreeMap::from([("decision".into(), prompt)])),
            Some(key),
        )
        .into())
    }

    fn take_answer(
        &self,
        who: &PersonId,
        id: &str,
        key: &str,
        response: Option<&Value>,
    ) -> Result<Option<bool>, ErrorData> {
        let yes = decision(response)?;
        let mut questions = self.modern.questions.lock().map_err(|_| busy())?;
        if !questions
            .get(key)
            .is_some_and(|q| &q.person == who && q.id == id && q.until > (self.now)())
        {
            return Err(ErrorData::invalid_params(
                "Unknown confirmation state",
                None,
            ));
        }
        questions.remove(key);
        Ok(yes)
    }

    fn search_task(
        &self,
        context: &RequestContext<RoleServer>,
        text: String,
    ) -> Result<CallToolResponse, ErrorData> {
        let who = task_caller(context)?;
        let now = (self.now)();
        let mut jobs = self.modern.jobs.lock().map_err(|_| busy())?;
        jobs.retain(|_, job| job.until > now);
        if jobs.len() >= 64 {
            return Err(busy());
        }
        let files = self.files.clone();
        let person = who.clone();
        let visibility: Visible = Arc::default();
        let read_visibility = visibility.clone();
        let task = self.modern.tasks.spawn(
            TaskOptions::new().with_ttl_ms(Some(TTL as u64)),
            move |task| {
                Box::pin(async move {
                    let read = tokio::task::spawn_blocking(move || {
                        let opened = match files.load(&person) {
                            Ok(opened) => opened,
                            Err(err) => return Ok(answer(Err(err), None, vec![])),
                        };
                        *read_visibility.lock().map_err(|_| busy())? = opened
                            .book
                            .matters
                            .iter()
                            .filter(|m| may_see(m, &person))
                            .map(|m| m.id.0.clone())
                            .collect();
                        let matches = views::search(&opened.book, &person, &text);
                        Ok(answer(
                            Ok(json!({"count":matches.len(),"matters":matches})),
                            views::hint(&opened.book, &person),
                            opened.warnings,
                        ))
                    });
                    tokio::select! {
                        _ = task.cancelled() => Err(TaskExit::Cancelled),
                        result = read => result.map_err(|_| busy())?,
                    }
                })
            },
        );
        jobs.insert(
            task.task_id.clone(),
            Job {
                person: who,
                until: now + TTL,
                visible_at_search: visibility,
            },
        );
        Ok(CreateTaskResult::new(task).into())
    }

    pub(super) fn task_authority(
        &self,
        context: &RequestContext<RoleServer>,
        id: &str,
    ) -> Result<(PersonId, Visible), ErrorData> {
        let who = task_caller(context)?;
        let jobs = self.modern.jobs.lock().map_err(|_| busy())?;
        let job = jobs
            .get(id)
            .filter(|job| job.person == who && job.until > (self.now)())
            .ok_or_else(missing_task)?;
        Ok((who, job.visible_at_search.clone()))
    }

    pub(super) async fn task_result(
        &self,
        context: &RequestContext<RoleServer>,
        id: &str,
    ) -> Result<rmcp::model::GetTaskResult, ErrorData> {
        let (who, visibility) = self.task_authority(context, id)?;
        let task = self.modern.tasks.get_task(id).map_err(|_| missing_task())?;
        if matches!(task.payload, TaskPayload::Completed { .. }) {
            let files = self.files.clone();
            let accessible = tokio::task::spawn_blocking(move || {
                let current = files.load(&who).ok()?;
                let _vault = current.vault().ok()?;
                let visible: BTreeSet<_> = current
                    .book
                    .matters
                    .iter()
                    .filter(|m| may_see(m, &who))
                    .map(|m| m.id.0.as_str())
                    .collect();
                Some(
                    visibility
                        .lock()
                        .ok()?
                        .iter()
                        .all(|id| visible.contains(id.as_str())),
                )
            })
            .await
            .unwrap_or_default()
            .unwrap_or(false);
            if !accessible {
                return Err(ErrorData::invalid_params(
                    "Task result is no longer available; start a new search",
                    None,
                ));
            }
        }
        Ok(rmcp::model::GetTaskResult::new(task))
    }
}

fn task_caller(context: &RequestContext<RoleServer>) -> Result<PersonId, ErrorData> {
    caller(
        context
            .extensions
            .get::<http::request::Parts>()
            .ok_or_else(missing_task)?,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_submitted_form_with_a_boolean_records_a_decision() {
        assert_eq!(decision(Some(&json!({"action":"cancel"}))).unwrap(), None);
        assert_eq!(
            decision(Some(&json!({"action":"accept","content":{"yes":false}}))).unwrap(),
            Some(false)
        );
        assert!(decision(Some(&json!({"action":"accept","content":{"yes":"true"}}))).is_err());
        assert!(decision(None).is_err());
        assert_eq!(
            pending_find(json!({"answer":"test"}).as_object()),
            Some("test")
        );
        assert_eq!(
            pending_find(json!({"answer":"test","yes":false}).as_object()),
            None
        );
    }
}
