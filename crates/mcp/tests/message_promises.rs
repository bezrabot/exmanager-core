//! Invented messages through fresh CLI processes against a fake model server;
//! the find is then answered over MCP with the existing tool.

use axum::{Router, body::Bytes, http::StatusCode, routing::post};
use exmanager_core::people::PersonId;
use exmanager_mcp::{
    callers::Callers,
    files::Files,
    server::{allowed_hosts, mcp_router},
};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

const OWNER: &str = "invented-owner-17";
const OTHER: &str = "invented-other-31";
const CHAT: &str = "invented-chat-5";
const LINK: &str = "https://chat.invalid/c/5/messages/1";
const OTHER_LINK: &str = "https://chat.invalid/c/5/messages/2";
const TEXT: &str = "I will send the invented document tomorrow.";
const QUIET: &str = "The invented weather is fine.";
const PROMISE: &str = "An invented promise to send the document.";

struct TestCallers;

impl Callers for TestCallers {
    fn who(&self, headers: &http::HeaderMap) -> Option<PersonId> {
        match headers.get(http::header::AUTHORIZATION)?.to_str().ok()? {
            "Bearer invented-owner-17" => Some(PersonId(OWNER.into())),
            "Bearer invented-other-31" => Some(PersonId(OTHER.into())),
            _ => None,
        }
    }
}

fn record_count(folder: &Path) -> usize {
    // The file book puts a .history directory alongside the records.
    fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "md"))
        .count()
}

fn word(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

async fn run(root: &Path, args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_exmanager-mcp"));
    command.args(args).arg("--data").arg(root.join("data"));
    tokio::task::spawn_blocking(move || command.output().unwrap())
        .await
        .unwrap()
}

async fn intake(root: &Path, link: &str, text: &str, base: &str) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_exmanager-mcp"));
    command
        .args([
            "message-intake",
            OWNER,
            "--chat",
            CHAT,
            "--link",
            link,
            "--author",
            "invented-author",
            "--at",
            "1767072000000",
            "--text",
            text,
            "--model-base",
            base,
            "--model",
            "invented-model",
            "--key-file",
        ])
        .arg(root.join("test-key"))
        .args(["--timeout-seconds", "5", "--data"])
        .arg(root.join("data"));
    tokio::task::spawn_blocking(move || command.output().unwrap())
        .await
        .unwrap()
}

async fn tool(base: &str, token: &str, name: &str, arguments: Value) -> (Value, bool) {
    let response = reqwest::Client::builder()
        .no_proxy()
        .timeout(std::time::Duration::from_secs(5))
        .build()
        .unwrap()
        .post(format!("{base}/mcp"))
        .bearer_auth(token)
        .header("Accept", "application/json, text/event-stream")
        .header("MCP-Protocol-Version", "2026-07-28")
        .header("Mcp-Method", "tools/call")
        .header("Mcp-Name", name)
        .json(&json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {
                "name": name, "arguments": arguments,
                "_meta": {
                    "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                    "io.modelcontextprotocol/clientInfo": {"name": "test", "version": "1"},
                    "io.modelcontextprotocol/clientCapabilities": {}
                }
            }
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .text()
        .await
        .unwrap();
    let reply: Value = serde_json::from_str(&response).unwrap_or_else(|_| {
        let data = response
            .lines()
            .find_map(|line| line.strip_prefix("data: "))
            .unwrap();
        serde_json::from_str(data).unwrap()
    });
    let result = &reply["result"];
    let text = result["content"][0]["text"].as_str().unwrap();
    (
        serde_json::from_str(text).unwrap_or_else(|_| json!(text)),
        result["isError"].as_bool().unwrap_or(false),
    )
}

#[tokio::test]
async fn only_an_allowed_chat_reaches_the_model_and_a_promise_becomes_one_find() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let data = root.join("data");
    let files = Files::open(&data).unwrap();
    let owner = data.join("private").join(OWNER);
    let other = data.join("private").join(OTHER);
    for vault in [&owner, &other] {
        for dir in ["matters", "finds"] {
            fs::create_dir_all(vault.join(dir)).unwrap();
        }
    }
    fs::write(root.join("test-key"), "invented-key").unwrap();
    let chats = |vault: &PathBuf| fs::read_to_string(vault.join("chats.json")).unwrap_or_default();

    let calls = Arc::new(AtomicUsize::new(0));
    let seen = Arc::new(Mutex::new(Vec::<Value>::new()));
    let handler = {
        let calls = calls.clone();
        let seen = seen.clone();
        move |headers: http::HeaderMap, body: Bytes| async move {
            let request: Value = serde_json::from_slice(&body).unwrap();
            seen.lock().unwrap().push(request.clone());
            assert_eq!(headers[http::header::AUTHORIZATION], "Bearer invented-key");
            match calls.fetch_add(1, Ordering::SeqCst) {
                0 => (
                    StatusCode::SERVICE_UNAVAILABLE,
                    "invented failure".to_owned(),
                ),
                _ => {
                    let text = request["messages"][1]["content"].as_str().unwrap();
                    let promises = if text.contains(QUIET) {
                        json!([])
                    } else {
                        json!([PROMISE])
                    };
                    let content = json!({"promises": promises}).to_string();
                    (
                        StatusCode::OK,
                        json!({"choices": [{"message": {"content": content}}]}).to_string(),
                    )
                }
            }
        }
    };
    let stop = CancellationToken::new();
    let router = mcp_router(
        files,
        Arc::new(TestCallers),
        http::HeaderValue::from_static("Bearer"),
        stop.child_token(),
        || 0,
        allowed_hosts("http://127.0.0.1"),
    )
    .merge(Router::new().route("/chat/completions", post(handler)));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let shutdown = stop.clone();
    let server = tokio::spawn(async move {
        axum::serve(listener, router)
            .with_graceful_shutdown(shutdown.cancelled_owned())
            .await
            .unwrap();
    });

    // A chat nobody decided about is asked once, and nothing of it is kept.
    let out = intake(root, LINK, TEXT, &base).await;
    assert!(out.status.success(), "{out:?}");
    assert_eq!(word(&out), format!("ask: may I read chat {CHAT}?"));
    let out = intake(root, LINK, TEXT, &base).await;
    assert_eq!(word(&out), "undecided");
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(record_count(&owner.join("finds")), 0);
    assert!(!chats(&owner).contains("chat.invalid"));

    // A refused chat stays closed.
    let out = run(
        root,
        &["chats", OWNER, CHAT, "--read", "no", "--category", "work"],
    )
    .await;
    assert!(out.status.success(), "{out:?}");
    let out = intake(root, LINK, TEXT, &base).await;
    assert_eq!(word(&out), "refused");
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(record_count(&owner.join("finds")), 0);
    assert!(!chats(&owner).contains("chat.invalid"));

    // The person alone opens it, without a model.
    let out = run(
        root,
        &["chats", OWNER, CHAT, "--read", "yes", "--category", "work"],
    )
    .await;
    assert!(out.status.success(), "{out:?}");
    let out = run(root, &["chats", OWNER]).await;
    assert_eq!(
        word(&out),
        format!("{CHAT}\tread=yes\tcategory=work\ttaken=0")
    );

    // A failing model stores nothing, so the same message can come again.
    let out = intake(root, LINK, TEXT, &base).await;
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("HTTP 503"),
        "{out:?}"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(record_count(&owner.join("finds")), 0);
    assert!(!chats(&owner).contains("chat.invalid"));

    let out = intake(root, LINK, TEXT, &base).await;
    assert!(out.status.success(), "{out:?}");
    assert_eq!(word(&out), "found 1");
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(record_count(&owner.join("finds")), 1);

    // The same message is taken once.
    let out = intake(root, LINK, TEXT, &base).await;
    assert_eq!(word(&out), "already taken");
    let out = intake(root, OTHER_LINK, QUIET, &base).await;
    assert_eq!(word(&out), "nothing");
    let out = intake(root, OTHER_LINK, QUIET, &base).await;
    assert_eq!(word(&out), "already taken");
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    assert_eq!(record_count(&owner.join("finds")), 1);

    {
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 3);
        assert_eq!(seen[1]["model"], "invented-model");
        assert!(
            seen[1]["messages"][1]["content"]
                .as_str()
                .unwrap()
                .contains(TEXT)
        );
    }
    assert_eq!(chats(&owner).matches("chat.invalid").count(), 2);
    assert!(!other.join("chats.json").exists());
    assert_eq!(record_count(&other.join("finds")), 0);

    // The existing find answer: yes makes a matter from the find.
    let (finds, error) = tool(&base, OWNER, "finds", json!({})).await;
    assert!(!error);
    let finds = finds.as_array().unwrap();
    assert_eq!(finds.len(), 1);
    assert_eq!(finds[0]["text"], PROMISE);
    assert_eq!(finds[0]["source"], LINK);
    assert_eq!(
        tool(&base, OTHER, "finds", json!({})).await,
        (json!([]), false)
    );
    let (answered, error) = tool(
        &base,
        OWNER,
        "finds",
        json!({"answer": finds[0]["id"], "yes": true}),
    )
    .await;
    assert!(!error, "{answered}");
    assert_eq!(record_count(&owner.join("matters")), 1);
    stop.cancel();
    server.await.unwrap();
}

#[tokio::test]
async fn consented_two_speaker_meeting_yields_grounded_private_finds() {
    use exmanager_core::people::{GroupId, Membership, Person, Role};
    use matters_in_files::{Document, Store};

    const SOURCE: &str = "https://recorder.invalid/meetings/17";
    const FIRST: &str = "Fixture-A: I will send the draft to Fixture-B by 2031-02-03.";
    const SECOND: &str = "Fixture-B: I will check the totals.";
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let data = root.join("data");
    let files = Files::open(&data).unwrap();
    for (id, name) in [(OWNER, "Fixture-A"), (OTHER, "Fixture-B")] {
        for dir in ["matters", "finds"] {
            fs::create_dir_all(data.join("private").join(id).join(dir)).unwrap();
        }
        Store::new(data.join("directory/people"))
            .create(&Document::new(Person {
                id: PersonId(id.into()),
                name: name.into(),
                addresses: vec![],
            }))
            .unwrap();
    }

    let memberships = [OWNER, OTHER].map(|id| Membership {
        person: PersonId(id.into()),
        group: GroupId("fixture-team".into()),
        role: Role::Member,
        since: 0,
        until: None,
    });
    fs::write(
        data.join("directory/memberships.json"),
        serde_json::to_vec(&memberships).unwrap(),
    )
    .unwrap();
    let transcript = format!("{FIRST}\n{SECOND}\n");
    let calls = Arc::new(AtomicUsize::new(0));
    let handler = {
        let calls = calls.clone();
        let transcript = transcript.clone();
        move |body: Bytes| {
            let calls = calls.clone();
            let transcript = transcript.clone();
            async move {
                calls.fetch_add(1, Ordering::SeqCst);
                let request: Value = serde_json::from_slice(&body).unwrap();
                assert_eq!(request["messages"][1]["content"], transcript);
                let content = json!({"promises": [
                    {"quote": FIRST, "text": "send the draft", "doer": "Fixture-A",
                     "needed_by": "Fixture-B", "due": "2031-02-03"},
                    {"quote": SECOND, "text": "check the totals", "doer": "Fixture-B",
                     "needed_by": "Fixture-A", "due": "2031-02-03"}
                ]})
                .to_string();
                axum::Json(json!({"choices": [{"message": {"content": content}}]}))
            }
        }
    };
    let stop = CancellationToken::new();
    let router = mcp_router(
        files,
        Arc::new(TestCallers),
        http::HeaderValue::from_static("Bearer"),
        stop.child_token(),
        || 0,
        allowed_hosts("http://127.0.0.1"),
    )
    .merge(Router::new().route("/chat/completions", post(handler)));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let shutdown = stop.clone();
    let server = tokio::spawn(async move {
        axum::serve(listener, router)
            .with_graceful_shutdown(shutdown.cancelled_owned())
            .await
            .unwrap();
    });
    let path = root.join("fixture.txt");
    let args = [
        "meeting-intake",
        OWNER,
        "--transcript",
        path.to_str().unwrap(),
        "--source",
        SOURCE,
        "--model-base",
        &base,
        "--model",
        "invented-model",
        "--timeout-seconds",
        "5",
    ];
    // Without consent, refuse before even attempting to read the absent file.
    let denied = run(root, &args).await;
    assert!(!denied.status.success());
    assert!(String::from_utf8_lossy(&denied.stderr).contains("participant consent"));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    fs::write(&path, &transcript).unwrap();
    let args: Vec<_> = args.into_iter().chain(["--consent", "yes"]).collect();
    let imported = run(root, &args).await;
    assert!(imported.status.success(), "{imported:?}");
    assert_eq!(word(&imported), "found 2");
    assert_eq!(word(&run(root, &args).await), "already taken");
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    let matters = data.join("private").join(OWNER).join("matters");
    assert_eq!(record_count(&matters), 0);
    assert_eq!(
        tool(&base, OTHER, "finds", json!({})).await,
        (json!([]), false)
    );
    let (finds, error) = tool(&base, OWNER, "finds", json!({})).await;
    assert!(!error, "{finds}");
    let finds = finds.as_array().unwrap();
    assert_eq!(finds.len(), 2);
    let first = finds
        .iter()
        .find(|f| f["text"] == "send the draft")
        .unwrap();
    let second = finds
        .iter()
        .find(|f| f["text"] == "check the totals")
        .unwrap();
    assert_eq!(first["source"], SOURCE);
    assert_eq!(second["source"], SOURCE);
    assert_eq!(
        first["meeting"],
        json!({
            "quote": FIRST, "doer": "Fixture-A", "needed_by": "Fixture-B", "due": "2031-02-03"
        })
    );
    assert_eq!(
        second["meeting"],
        json!({"quote": SECOND, "doer": "Fixture-B"})
    );

    let (accepted, error) = tool(
        &base,
        OWNER,
        "finds",
        json!({"answer": first["id"], "yes": true}),
    )
    .await;
    assert!(!error, "{accepted}");
    let matter = &accepted["changed"][0];
    assert_eq!(matter["source"], SOURCE);
    assert_eq!(matter["doer"], format!("person:{OWNER}"));
    assert_eq!(matter["needed_by"], format!("person:{OTHER}"));
    assert_eq!(
        matter["due"],
        chrono::NaiveDate::from_ymd_opt(2031, 2, 3)
            .unwrap()
            .and_hms_opt(0, 0, 0)
            .unwrap()
            .and_utc()
            .timestamp_millis()
    );

    let (accepted, error) = tool(
        &base,
        OWNER,
        "finds",
        json!({"answer": second["id"], "yes": true}),
    )
    .await;
    assert!(!error, "{accepted}");
    assert_eq!(accepted["changed"][0]["due"], Value::Null);
    assert_eq!(record_count(&matters), 2);
    let (undone, error) = tool(&base, OWNER, "undo_last", json!({})).await;
    assert!(!error, "{undone}");
    assert_eq!(
        tool(&base, OWNER, "finds", json!({})).await,
        (json!([second]), false)
    );

    stop.cancel();
    server.await.unwrap();
}
