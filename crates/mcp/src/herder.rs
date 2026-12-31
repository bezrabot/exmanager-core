//! The watcher supplies the words to share. Herder owns the item and all
//! worker rights; we keep a journaled read-back, never a worker credential.

use crate::book::{self, Book, Edit, Refusal};
use crate::files::Files;
use crate::views;
use exmanager_core::Millis;
use exmanager_core::matters::{HerderWork, Matter, State, WorkState};
use exmanager_core::people::PersonId;
use rmcp::schemars;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs::{File, OpenOptions};
use std::path::Path;
use std::time::Duration;
use url::{Host, Url};

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub(crate) struct WorkArgs {
    id: String,
    #[serde(flatten)]
    action: Action,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case")]
enum Action {
    /// File the exact approved words, not the matter's private notes or source.
    Hand { text: String, check: String },
    /// Read the linked item, including one that has closed.
    Sync,
    /// Ask Herder to withdraw work that has not finished.
    Cancel,
}

#[derive(Deserialize)]
struct Connection {
    url: String,
    token: String,
    topic: String,
    member: String,
}

struct Target {
    endpoint: Url,
    link: String,
    item: String,
}

fn prepare(book: &Book, who: &PersonId, args: &WorkArgs) -> Result<(), Refusal> {
    let matter = book::find_visible(book, who, &args.id)?;
    if &matter.watcher != who || !matter.viewers.is_empty() {
        return Err(Refusal::NotAllowed(
            "only the watcher of a private matter can use its Herder work".into(),
        ));
    }
    if let Action::Hand { text, check } = &args.action {
        if matter.state != State::Open && matter.herder.is_none() {
            return Err(Refusal::Invalid(
                "only open matters can be handed on".into(),
            ));
        }
        if text.trim().is_empty() || check.trim().is_empty() {
            return Err(Refusal::Invalid(
                "provide the approved text and check".into(),
            ));
        }
    }
    Ok(())
}

impl Connection {
    fn target(&self, who: &PersonId, id: &str) -> Result<Target, Refusal> {
        let invalid = || Refusal::Invalid("the private Herder connection is invalid".into());
        let endpoint = Url::parse(&self.url).map_err(|_| invalid())?;
        let loopback = match endpoint.host() {
            Some(Host::Ipv4(ip)) => ip.is_loopback(),
            Some(Host::Ipv6(ip)) => ip.is_loopback(),
            _ => false,
        };
        if !(endpoint.scheme() == "https" || (endpoint.scheme() == "http" && loopback))
            || endpoint.host().is_none()
            || endpoint.path() != "/mcp"
            || !endpoint.username().is_empty()
            || endpoint.password().is_some()
            || endpoint.query().is_some()
            || endpoint.fragment().is_some()
            || self.token.trim().is_empty()
            || self.member.trim().is_empty()
            || self.topic.trim().is_empty()
        {
            return Err(invalid());
        }
        let mut link = endpoint.clone();
        link.set_path("/unfinished");
        link.query_pairs_mut().append_pair("plan", &self.topic);
        // The same scope and matter always find the same item, including
        // after a lost response, an interrupted save or a local undo.
        let key = json!([who.0, id]).to_string();
        let item = format!("exm-{:x}", Sha256::digest(key.as_bytes()));
        Ok(Target {
            endpoint,
            link: link.into(),
            item,
        })
    }
}

fn lookup_work(matter: &Matter, target: &Target) -> Result<(), Refusal> {
    if matter
        .herder
        .as_ref()
        .is_some_and(|prior| prior.link != target.link || prior.item != target.item)
    {
        return Err(Refusal::Invalid(
            "restore the original Herder connection to manage this item".into(),
        ));
    }
    Ok(())
}

fn readback(value: &Value, topic: &str, target: &Target) -> Result<HerderWork, Refusal> {
    if value["id"] != target.item || value["topic"] != topic {
        return Err(Refusal::Invalid("Herder returned a different item".into()));
    }
    let state: WorkState = serde_json::from_value(value["state"].clone())
        .map_err(|_| Refusal::Invalid("Herder returned an unknown work state".into()))?;
    let proof = if state == WorkState::Done {
        let proof = value["note"]
            .as_str()
            .filter(|note| !note.trim().is_empty())
            .ok_or_else(|| {
                Refusal::Invalid("Herder closed the item without proof; matter unchanged".into())
            })?;
        Some(proof.to_owned())
    } else {
        None
    };
    Ok(HerderWork {
        link: target.link.clone(),
        topic: topic.into(),
        item: target.item.clone(),
        state,
        proof,
    })
}

fn record(book: &Book, who: &PersonId, before: &Matter, work: HerderWork) -> Edit {
    let mut after = before.clone();
    let mut warnings = vec![];
    if work.state == WorkState::Done && after.state == State::Open {
        if book::open_children(book, who, &after.id).is_empty() {
            after.state = State::Done;
        } else {
            warnings.push("Herder finished, but the matter still has open sub-matters".into());
        }
    }
    after.herder = Some(work);
    let matters = if before == &after {
        vec![]
    } else {
        vec![(Some(before.clone()), after)]
    };
    Edit {
        matters,
        warnings,
        ..Edit::default()
    }
}

#[cfg(unix)]
fn connection(vault: &Path) -> Result<Connection, Refusal> {
    use std::os::unix::fs::PermissionsExt;
    let path = vault.join("herder.json");
    let unavailable =
        || Refusal::Invalid("configure a private Herder connection in your vault first".into());
    let metadata = std::fs::symlink_metadata(&path).map_err(|_| unavailable())?;
    if !metadata.is_file() || metadata.permissions().mode() & 0o077 != 0 {
        return Err(unavailable());
    }
    let file = File::open(path).map_err(|_| unavailable())?;
    serde_json::from_reader(file).map_err(|_| unavailable())
}

#[cfg(not(unix))]
fn connection(_vault: &Path) -> Result<Connection, Refusal> {
    Err(Refusal::Invalid(
        "private Herder connections require Unix file permissions".into(),
    ))
}

async fn call(
    client: &reqwest::Client,
    connection: &Connection,
    target: &Target,
    tool: &str,
    arguments: Value,
) -> Result<Option<Value>, Refusal> {
    let failed = || {
        Refusal::Invalid(
            "Herder did not confirm the item; retry against the same connection".into(),
        )
    };
    let result: Value = client
        .post(target.endpoint.clone())
        .bearer_auth(&connection.token)
        .header("Accept", "application/json, text/event-stream")
        .header("MCP-Protocol-Version", "2026-07-28")
        .header("Mcp-Method", "tools/call")
        .header("Mcp-Name", tool)
        .json(
            &json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
                "name":tool, "arguments":arguments, "_meta":{
                    "io.modelcontextprotocol/protocolVersion":"2026-07-28",
                    "io.modelcontextprotocol/clientInfo":{"name":"exmanager","version":"0.0.1"},
                    "io.modelcontextprotocol/clientCapabilities":{}
                }
            }}),
        )
        .send()
        .await
        .map_err(|_| failed())?
        .error_for_status()
        .map_err(|_| failed())?
        .json()
        .await
        .map_err(|_| failed())?;
    let receipt = &result["result"];
    let data = &receipt["structuredContent"];
    if receipt["isError"] == true {
        if tool == "goal_list" && data["code"] == "task_not_found" {
            return Ok(None);
        }
        return Err(failed());
    }
    if result["id"] != 1 || !data.is_object() {
        return Err(failed());
    }
    Ok(Some(data.clone()))
}

async fn current(
    client: &reqwest::Client,
    connection: &Connection,
    target: &Target,
) -> Result<Option<HerderWork>, Refusal> {
    call(
        client,
        connection,
        target,
        "goal_list",
        json!({"topic":connection.topic,"id":target.item}),
    )
    .await?
    .map(|data| readback(&data["item"], &connection.topic, target))
    .transpose()
}

async fn exchange(
    connection: &Connection,
    target: &Target,
    action: Action,
    linked: bool,
) -> Result<HerderWork, Refusal> {
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .timeout(Duration::from_secs(8))
        .build()
        .map_err(|_| Refusal::Invalid("Herder connection is unavailable".into()))?;
    let topic = &connection.topic;
    let work = current(&client, connection, target).await?;
    let mut args = json!({"topic":topic,"id":target.item,"me":connection.member});
    let cancel = matches!(action, Action::Cancel);
    match action {
        Action::Hand { text, check } if !linked && work.is_none() => {
            let title: String = text
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .filter(|c| !c.is_control())
                .take(80)
                .collect();
            args["title"] = json!(title.trim_end());
            args["text"] = json!(text);
            args["check"] = json!(check);
            args["state"] = json!("open");
        }
        Action::Cancel
            if work.as_ref().is_some_and(|w| {
                matches!(
                    w.state,
                    WorkState::Open | WorkState::Active | WorkState::Blocked
                )
            }) =>
        {
            args["state"] = json!("cancelled");
        }
        _ => {
            return work
                .ok_or_else(|| Refusal::Invalid("no item in the configured Herder topic".into()));
        }
    }
    let work = match call(&client, connection, target, "goal_set", args).await {
        Ok(Some(data)) => readback(&data["task"], topic, target)?,
        // A timeout or interrupted response need not mean the write failed.
        // Look up that exact item before returning, without replaying the write.
        Err(error) => current(&client, connection, target).await?.ok_or(error)?,
        Ok(None) => unreachable!("only goal_list can report a missing item"),
    };
    if cancel && !matches!(work.state, WorkState::Cancelled | WorkState::Done) {
        return Err(Refusal::Invalid(
            "Herder did not cancel its item; manage it in Herder".into(),
        ));
    }
    Ok(work)
}

pub(crate) async fn run(
    files: Files,
    who: PersonId,
    args: WorkArgs,
    now: Millis,
) -> Result<Value, Refusal> {
    let failed =
        || Refusal::Invalid("file operation interrupted; retry against the same connection".into());
    let (connection, target, revision, lock, args, linked) = tokio::task::spawn_blocking({
        let files = files.clone();
        let who = who.clone();
        let id = args.id.clone();
        move || {
            let opened = files.load(&who)?;
            prepare(&opened.book, &who, &args)?;
            let vault = opened.vault()?;
            let connection = connection(vault)?;
            let target = connection.target(&who, &id)?;
            let matter = book::find_visible(&opened.book, &who, &id)?;
            lookup_work(matter, &target)?;
            // Serialize attempts through one person's connection, without
            // holding the common book lock during Herder calls.
            let lock = OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .open(vault.join(".history/herder.lock"))
                .map_err(|_| Refusal::Invalid("private Herder lock is unavailable".into()))?;
            lock.try_lock().map_err(|_| {
                Refusal::Invalid("Herder work is already in progress; retry".into())
            })?;
            Ok::<_, Refusal>((
                connection,
                target,
                opened.revision(&id)?,
                lock,
                args,
                matter.herder.is_some(),
            ))
        }
    })
    .await
    .map_err(|_| failed())??;
    let work = exchange(&connection, &target, args.action, linked).await?;
    tokio::task::spawn_blocking(move || {
        let _lock = lock;
        let mut opened = files.load(&who)?;
        let before = book::find_visible(&opened.book, &who, &args.id)?;
        if opened.revision(&args.id)? != revision {
            return Err(Refusal::Invalid(
                "matter changed; retry to read back the same Herder item".into(),
            ));
        }
        let edit = record(&opened.book, &who, before, work);
        opened.write(&edit)?;
        let matter = book::find_visible(&opened.book, &who, &args.id)?;
        let mut view = serde_json::to_value(views::view(&opened.book, &who, matter, now))
            .expect("matter view serializes");
        view["warnings"] = json!(edit.warnings);
        Ok(view)
    })
    .await
    .map_err(|_| failed())?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::book::tests::matter;

    fn configured() -> Connection {
        Connection {
            url: "https://herder.example.invalid/mcp".into(),
            topic: "fixture".into(),
            member: "fixture-member".into(),
            token: "invented-token".into(),
        }
    }

    #[test]
    fn target_is_stable_for_the_matter_and_refuses_insecure_or_embedded_authority() {
        let mut connection = configured();
        let owner = PersonId("owner".into());
        let target = connection.target(&owner, "matter").unwrap();
        assert_eq!(
            connection.target(&owner, "matter").unwrap().item,
            target.item
        );
        assert_ne!(
            connection.target(&owner, "other").unwrap().item,
            target.item
        );
        assert_ne!(
            connection
                .target(&PersonId("other".into()), "matter")
                .unwrap()
                .item,
            target.item
        );
        for bad in [
            "http://herder.example.invalid/mcp",
            "https://name@herder.example.invalid/mcp",
            "https://herder.example.invalid/mcp?token=fixture",
        ] {
            connection.url = bad.into();
            assert!(connection.target(&owner, "matter").is_err());
        }
    }

    #[test]
    fn only_a_private_watcher_can_hand_on_approved_words() {
        let owner = PersonId("owner".into());
        let viewer = PersonId("viewer".into());
        let mut book = Book {
            matters: vec![matter("matter", "owner", None)],
            ..Book::default()
        };
        let request = WorkArgs {
            id: "matter".into(),
            action: Action::Hand {
                text: "Check the sample".into(),
                check: "Show the count".into(),
            },
        };
        assert!(prepare(&book, &owner, &request).is_ok());
        assert!(matches!(
            prepare(&book, &viewer, &request),
            Err(Refusal::NotFound(_))
        ));
        book.matters[0].viewers.insert(viewer.clone());
        assert!(prepare(&book, &viewer, &request).is_err());
        assert!(prepare(&book, &owner, &request).is_err());
    }

    #[test]
    fn only_matching_done_items_with_proof_can_finish_on_sync() {
        let connection = configured();
        let who = PersonId("owner".into());
        let mut before = matter("matter", "owner", None);
        let target = connection.target(&who, "matter").unwrap();
        let mut receipt = json!({"id":target.item,"topic":connection.topic,"state":"done"});
        assert!(readback(&receipt, &connection.topic, &target).is_err());
        receipt["note"] = json!("Counted three samples");
        assert!(readback(&receipt, "other", &target).is_err());
        let done = readback(&receipt, &connection.topic, &target).unwrap();
        let mut book = Book {
            matters: vec![before.clone(), matter("child", "owner", Some("matter"))],
            ..Book::default()
        };
        let with_child = record(&book, &who, &before, done.clone());
        assert_eq!(with_child.matters[0].1.state, State::Open);
        assert_eq!(with_child.warnings.len(), 1);
        book.matters.pop();
        let edit = record(&book, &who, &before, done.clone());
        before = edit.matters[0].1.clone();
        assert_eq!(before.state, State::Done);
        assert!(record(&book, &who, &before, done).matters.is_empty());
        assert!(lookup_work(&before, &target).is_ok());
        let changed = Target {
            link: "https://other.example.invalid".into(),
            ..target
        };
        assert!(lookup_work(&before, &changed).is_err());
    }
}
