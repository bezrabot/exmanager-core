//! Exercise ingestion across fresh CLI processes and read the result over MCP.

use axum::{Router, body::Bytes, http::StatusCode, routing::post};
use exmanager_core::people::PersonId;
use exmanager_mcp::{
    callers::Callers,
    files::Files,
    server::{allowed_hosts, mcp_router},
};
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::process::{Command, Output};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

const OWNER: &str = "invented-owner-17";
const OTHER: &str = "invented-other-31";
const SOURCE: &str = "https://voice.invalid/messages/123";
const ORIGINAL: &[u8] = b"OggS\x00\xff\x01invented-audio";
const TRANSCRIPT: &str = "A transcript invented for the test.";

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

fn one_recording(vault: &Path) {
    let entries: Vec<_> = fs::read_dir(vault.join("recordings"))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(entries.len(), 1);
    let entry = entries[0].path();
    assert_eq!(fs::read(entry.join("recording.ogg")).unwrap(), ORIGINAL);
    assert_eq!(fs::read_to_string(entry.join("source")).unwrap(), SOURCE);
}

fn record_count(folder: &Path) -> usize {
    // The file book puts a .history directory alongside the records.
    fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "md"))
        .count()
}

async fn run_voice(root: &Path, base: &str, upload: bool) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_exmanager-mcp"));
    command
        .args(["voice-intake", OWNER, "--data"])
        .arg(root.join("data"))
        .args([
            "--source",
            SOURCE,
            "--transcription-base",
            base,
            "--model",
            "invented-model",
            "--key-file",
        ])
        .arg(root.join("test-key"))
        .args(["--timeout-seconds", "5", "--max-bytes", "4096"]);
    if upload {
        command.arg("--recording").arg(root.join("upload.ogg"));
    }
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
async fn voice_intake_retries_across_restarts_without_duplicates_or_leaks() {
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
    let upload = root.join("upload.ogg");
    fs::write(&upload, ORIGINAL).unwrap();
    fs::write(root.join("test-key"), "invented-key").unwrap();

    let calls = Arc::new(AtomicUsize::new(0));
    let handler = {
        let calls = calls.clone();
        let owner = owner.clone();
        move |headers: http::HeaderMap, body: Bytes| async move {
            one_recording(&owner); // The private copy is already committed.
            assert_eq!(headers[http::header::AUTHORIZATION], "Bearer invented-key");
            assert!(body.windows(ORIGINAL.len()).any(|part| part == ORIGINAL));
            match calls.fetch_add(1, Ordering::SeqCst) {
                0 => (StatusCode::SERVICE_UNAVAILABLE, "invented failure"),
                1 => (StatusCode::OK, r#"{"text":"  "}"#),
                _ => (
                    StatusCode::OK,
                    r#"{"text":"A transcript invented for the test."}"#,
                ),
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
    .merge(Router::new().route("/audio/transcriptions", post(handler)));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let shutdown = stop.clone();
    let server = tokio::spawn(async move {
        axum::serve(listener, router)
            .with_graceful_shutdown(shutdown.cancelled_owned())
            .await
            .unwrap();
    });

    for (attempt, expected_error) in ["HTTP 503", "No text was recognized"]
        .into_iter()
        .enumerate()
    {
        let output = run_voice(root, &base, true).await;
        assert_eq!(output.status.code(), Some(2));
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(expected_error),
            "{output:?}"
        );
        one_recording(&owner);
        assert_eq!(record_count(&owner.join("finds")), 0);
        assert_eq!(record_count(&owner.join("matters")), 0);
        assert_eq!(calls.load(Ordering::SeqCst), attempt + 1);
        // A redelivery must not overwrite the original with different bytes.
        fs::write(&upload, b"different invented bytes").unwrap();
    }

    fs::remove_file(&upload).unwrap();
    let retry = run_voice(root, &base, false).await;
    assert!(retry.status.success(), "{retry:?}");
    fs::write(upload, ORIGINAL).unwrap();
    let duplicate = run_voice(root, &base, true).await;
    assert!(duplicate.status.success(), "{duplicate:?}");
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    one_recording(&owner);
    assert_eq!(record_count(&owner.join("finds")), 1);
    assert_eq!(record_count(&owner.join("matters")), 0);
    assert_eq!(fs::read_dir(data.join("shared")).unwrap().count(), 0);
    assert!(!other.join("recordings").exists());

    let (finds, error) = tool(&base, OWNER, "finds", json!({})).await;
    assert!(!error);
    let finds = finds.as_array().unwrap();
    assert_eq!(finds.len(), 1);
    assert_eq!(finds[0]["text"], TRANSCRIPT);
    assert_eq!(finds[0]["source"], SOURCE);
    assert_eq!(
        tool(&base, OTHER, "finds", json!({})).await,
        (json!([]), false)
    );
    let (refusal, error) = tool(
        &base,
        OTHER,
        "finds",
        json!({"answer": finds[0]["id"], "yes": true}),
    )
    .await;
    assert!(error);
    assert_eq!(refusal, "no matter or find with this id");

    // The usual undo takes back the find but does not discard the original.
    assert!(!tool(&base, OWNER, "undo_last", json!({})).await.1);
    assert_eq!(
        tool(&base, OWNER, "finds", json!({})).await,
        (json!([]), false)
    );
    one_recording(&owner);
    stop.cancel();
    server.await.unwrap();
}
