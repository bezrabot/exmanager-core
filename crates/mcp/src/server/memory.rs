//! Both engines take only the signed-in person's socket. The book, not either
//! engine, supplies the views that leave MCP.
use super::answer;
use crate::book::Refusal;
use crate::files::Files;
use crate::views::{self, MatterView};
use exmanager_core::{Millis, matters::may_see, people::PersonId};
use rmcp::{ErrorData, model::CallToolResult};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::time::Duration;

#[derive(Serialize)]
pub(crate) struct Document {
    pub id: String,
    pub text: String,
}

pub(crate) struct Candidate {
    pub path: PathBuf,
    pub exact_text: String,
    pub document: Document,
    pub view: MatterView,
}

pub(super) async fn search(
    files: Files,
    who: PersonId,
    text: String,
    now: Millis,
) -> Result<(CallToolResult, BTreeSet<String>), ErrorData> {
    let query = text.trim().to_owned();
    let run_workers = !query.is_empty();
    let snapshot = tokio::task::spawn_blocking(move || -> Result<_, Refusal> {
        let mut opened = files.load(&who)?;
        let exact = views::search(&opened.book, &who, &text, now);
        let vault = opened
            .vault()
            .ok()
            .filter(|vault| {
                std::fs::symlink_metadata(vault.join(".memory-search"))
                    .is_ok_and(|marker| marker.is_file())
            })
            .map(Path::to_owned);
        let current = if run_workers && vault.is_some() {
            opened.memory_candidates(now)
        } else {
            BTreeMap::new()
        };
        let visible = opened
            .book
            .matters
            .iter()
            .filter(|m| may_see(m, &who))
            .map(|m| m.id.0.clone())
            .collect();
        opened.report_set_aside();
        Ok((
            visible,
            vault,
            current,
            exact,
            views::hint(&opened.book, &who),
            opened.warnings,
        ))
    })
    .await
    .map_err(|_| ErrorData::internal_error("file operation interrupted; reload", None))?;
    let (visible, vault, current, exact, hint, warnings) = match snapshot {
        Ok(snapshot) => snapshot,
        Err(error) => return Ok((answer(Err(error), None, vec![]), BTreeSet::new())),
    };
    let enabled = vault.is_some();
    let (paths, proposed) = match vault {
        Some(vault) if run_workers => {
            let docs: Vec<_> = current
                .values()
                .map(|candidate| &candidate.document)
                .collect();
            tokio::join!(grepmesh(&vault, &query), meaning(&vault, &query, docs))
        }
        _ => (None, None),
    };
    Ok((
        answer(
            Ok(reply(exact, &current, &query, enabled, paths, proposed)),
            hint,
            warnings,
        ),
        visible,
    ))
}

fn reply(
    mut exact: Vec<MatterView>,
    current: &BTreeMap<String, Candidate>,
    query: &str,
    enabled: bool,
    paths: Option<Vec<PathBuf>>,
    proposed: Option<Vec<String>>,
) -> Value {
    let mut ids: BTreeSet<_> = exact.iter().map(|view| view.id.clone()).collect();
    let grep_available = paths.is_some();
    let meaning_available = proposed.is_some();
    if let Some(paths) = paths {
        let paths: BTreeSet<_> = paths.into_iter().collect();
        let needle = query.to_lowercase();
        for candidate in current.values() {
            if paths.contains(&candidate.path)
                && candidate.exact_text.to_lowercase().contains(&needle)
                && ids.insert(candidate.view.id.clone())
            {
                exact.push(candidate.view.clone());
            }
        }
    }
    let mut meaning_ids = vec![];
    for id in proposed.into_iter().flatten() {
        if let Some(candidate) = current.get(&id)
            && ids.insert(id.clone())
        {
            exact.push(candidate.view.clone());
            meaning_ids.push(id);
        }
        if meaning_ids.len() == 5 {
            break;
        }
    }
    let mut warnings = vec![];
    if enabled && !query.is_empty() && !meaning_available {
        warnings.push("The meaning search is unavailable. Showing exact matches only.");
    }
    if enabled && !query.is_empty() && !grep_available {
        warnings.push(
            "GrepMesh is unavailable or incomplete. Exact title and source matches still work.",
        );
    }
    let status = |available| match (query.is_empty(), enabled, available) {
        (true, _, _) => "not_run",
        (false, false, _) => "disabled",
        (false, true, true) => "available",
        (false, true, false) => "unavailable",
    };
    json!({
        "count": exact.len(), "matters": exact, "meaning_matches": meaning_ids,
        "meaning_search": status(meaning_available), "grepmesh": status(grep_available),
        "warnings": warnings
    })
}

#[cfg(unix)]
async fn post(
    vault: &Path,
    socket: &str,
    endpoint: &str,
    body: Value,
    timeout_ms: u64,
) -> Option<String> {
    use std::os::unix::fs::FileTypeExt;
    let socket = vault.join(socket);
    if !std::fs::symlink_metadata(&socket)
        .ok()?
        .file_type()
        .is_socket()
    {
        return None;
    }
    let client = reqwest::Client::builder()
        .unix_socket(socket)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_millis(timeout_ms))
        .build()
        .ok()?;
    let mut response = client
        .post(format!("http://localhost/{endpoint}"))
        .header("Accept", "application/json, text/event-stream")
        .json(&body)
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?;
    let mut bytes = vec![];
    while let Some(chunk) = response.chunk().await.ok()? {
        if bytes.len() + chunk.len() > 1024 * 1024 {
            return None;
        }
        bytes.extend(chunk);
    }
    String::from_utf8(bytes).ok()
}

#[cfg(not(unix))]
async fn post(_: &Path, _: &str, _: &str, _: Value, _: u64) -> Option<String> {
    None
}

async fn meaning(vault: &Path, query: &str, documents: Vec<&Document>) -> Option<Vec<String>> {
    let body = post(
        vault,
        "m.sock",
        "search",
        json!({"query": query, "documents": documents}),
        1800,
    )
    .await?;
    serde_json::from_str(&body).ok()
}

async fn grepmesh(vault: &Path, query: &str) -> Option<Vec<PathBuf>> {
    let body = post(
        vault,
        "g.sock",
        "mcp",
        json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": "search", "arguments": {
                "query": query, "mode":"case_insensitive_literal", "hosts":"local",
                "rank":false, "budget_ms":750, "wait_ms":0, "limit":1000,
                "roots":["matters"]
            }}
        }),
        1050,
    )
    .await?;
    grep_paths(&body)
}

fn grep_paths(body: &str) -> Option<Vec<PathBuf>> {
    let envelope: Value = serde_json::from_str(body).ok().or_else(|| {
        body.lines()
            .filter_map(|line| line.strip_prefix("data:"))
            .filter_map(|data| serde_json::from_str(data.trim()).ok())
            .find(|value: &Value| value["id"] == 1)
    })?;
    let result = &envelope["result"];
    if result["isError"] == true {
        return None;
    }
    let data: Value = serde_json::from_str(result["content"][0]["text"].as_str()?).ok()?;
    if data["partial"] == true || data["truncated"] == true || data["state"] == "running" {
        return None;
    }
    data["results"]
        .as_array()?
        .iter()
        .map(|hit| Some(PathBuf::from(hit["path"].as_str()?)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::book::Book;
    use exmanager_core::matters::{Matter, MatterId, Party, State};
    use exmanager_core::people::PersonId;

    #[test]
    fn exact_first_then_verified_meaning_ids_without_duplicates() {
        let person = PersonId("fiction".into());
        let candidate = |id: &str, path: &str, text: &str| {
            let matter = Matter {
                id: MatterId(id.into()),
                title: id.into(),
                within: None,
                waits_for: vec![],
                doer: Party::Person(person.clone()),
                needed_by: Party::Person(person.clone()),
                watcher: person.clone(),
                viewers: BTreeSet::new(),
                due: None,
                source: None,
                state: State::Open,
                herder: None,
            };
            Candidate {
                path: path.into(),
                exact_text: text.into(),
                document: Document {
                    id: id.into(),
                    text: text.into(),
                },
                view: views::view(&Book::default(), &person, &matter, 0),
            }
        };
        let current = BTreeMap::from([
            ("a".into(), candidate("a", "/vault/a.md", "literal")),
            ("b".into(), candidate("b", "/vault/b.md", "Literal")),
            ("c".into(), candidate("c", "/vault/c.md", "different")),
        ]);
        let answer = reply(
            vec![current["a"].view.clone()],
            &current,
            "literal",
            true,
            Some(vec!["/vault/b.md".into(), "/vault/c.md".into()]),
            Some(vec!["missing".into(), "c".into(), "a".into(), "c".into()]),
        );
        let ids: Vec<_> = answer["matters"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| &m["id"])
            .collect();
        assert_eq!(ids, [&json!("a"), &json!("b"), &json!("c")]);
        assert_eq!(answer["meaning_matches"], json!(["c"]));
        assert_eq!(
            reply(vec![], &current, "", true, None, None)["meaning_search"],
            "not_run"
        );
    }

    #[test]
    fn grep_accepts_complete_mcp_answers_and_rejects_partial_answers() {
        let result = |data: Value| {
            json!({"id":1, "result":{"content":[{"text":data.to_string()}]}}).to_string()
        };
        let full = result(json!({"results":[{"path": "/vault/work.md"}]}));
        assert_eq!(grep_paths(&full), Some(vec!["/vault/work.md".into()]));
        assert_eq!(
            grep_paths(&format!("event: message\ndata: {full}\n\n")),
            grep_paths(&full)
        );
        assert_eq!(
            grep_paths(&result(json!({"partial":true,"results":[]}))),
            None
        );
        assert_eq!(
            grep_paths(&result(json!({"truncated":true,"results":[]}))),
            None
        );
    }
}
