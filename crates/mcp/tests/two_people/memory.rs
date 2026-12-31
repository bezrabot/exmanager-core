use super::*;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixListener;

#[tokio::test]
async fn meaning_is_private_and_exact_survives_when_its_worker_stops() {
    let dir = tempfile::tempdir().unwrap();
    let files = seed(dir.path());
    let vault = dir.path().join("private/anna");
    let (url, stop, _) = start_files(files).await;
    let mut anna = Client::connect(&url, ANNA_TOKEN, Protocol::New).await;
    let (result, error, _) = anna.tool("search", json!({"text":"gift plan"})).await;
    assert!(!error);
    assert_eq!(ids(&result), BTreeSet::from(["anna-secret-top".to_owned()]));
    assert_eq!(result["meaning_search"], "disabled");
    assert_eq!(result["grepmesh"], "disabled");
    assert_eq!(result["warnings"], json!([]));

    std::fs::write(vault.join(".memory-search"), "").unwrap();
    let listener = UnixListener::bind(vault.join("m.sock")).unwrap();
    let worker = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(&stream);
        let mut length = 0;
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            if line == "\r\n" {
                break;
            }
            if let Some((header, value)) = line.split_once(':')
                && header.eq_ignore_ascii_case("content-length")
            {
                length = value.trim().parse().unwrap();
            }
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        let request: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(request["query"], "present");
        assert_eq!(request["documents"].as_array().unwrap().len(), 3);
        assert!(!request.to_string().contains("boris"));
        // Even a broken sidecar must not add another person's record or duplicate a hit.
        let body = r#"["boris-secret-top","anna-secret-top","anna-secret-top","hall"]"#;
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
    });
    let (result, error, _) = anna.tool("search", json!({"text":"present"})).await;
    assert!(!error);
    assert_eq!(result["meaning_search"], "available");
    assert_eq!(result["count"], 1);
    assert_eq!(ids(&result), BTreeSet::from(["anna-secret-top".to_owned()]));
    worker.join().unwrap();
    std::fs::remove_file(vault.join("m.sock")).unwrap();

    let (result, error, _) = anna.tool("search", json!({"text":"gift plan"})).await;
    assert!(!error);
    assert_eq!(result["meaning_search"], "unavailable");
    assert!(
        result["warnings"]
            .to_string()
            .contains("meaning search is unavailable")
    );
    assert_eq!(ids(&result), BTreeSet::from(["anna-secret-top".to_owned()]));
    stop.cancel();
}

struct Worker(std::process::Child);

impl Worker {
    fn start(command: &mut std::process::Command) -> Self {
        Self(command.spawn().unwrap())
    }

    fn stop(&mut self) {
        let _ = self.0.kill();
        self.0.wait().unwrap();
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop();
    }
}

#[tokio::test]
#[ignore = "30-question trial: needs the local ONNX model, GrepMesh, and isolated loopback"]
async fn score_thirty_questions() {
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    let temp = tempfile::tempdir().unwrap();
    let files = Files::open(temp.path()).unwrap();
    let vault = temp.path().join("private/anna");
    let matters = vault.join("matters");
    std::fs::create_dir_all(&matters).unwrap();
    std::fs::create_dir(vault.join("finds")).unwrap();
    std::fs::write(vault.join(".memory-search"), "").unwrap();
    let mut cases = vec![];
    for line in include_str!("memory.tsv").lines() {
        let row: Vec<_> = line.split('\t').collect();
        let [key, kind, title, body, query] = row.as_slice() else {
            panic!("invalid score row");
        };
        let mut document = Document::new(matter(key, title, "anna", None, &[]));
        document.body = format!("\n{body}\n");
        std::fs::write(
            matters.join(format!("{key}.md")),
            record_to_text(&document).unwrap(),
        )
        .unwrap();
        cases.push((*key, *kind, *query));
    }
    assert_eq!(cases.len(), 30);

    let config = vault.join("grepmesh.json");
    std::fs::write(
        &config,
        json!({
            "host_id": "trial", "bind": "127.0.0.1:9419", "root": matters,
            "roots":{"matters":[matters]}, "peers":[],
            "limits":{"full_rebuild_min_free_percent":0.0},
            "ocr":{"enabled":false}
        })
        .to_string(),
    )
    .unwrap();
    let mut grep = Command::new(std::env::var_os("GREPMESH_BIN").unwrap());
    for name in [
        "HOME",
        "XDG_DATA_HOME",
        "XDG_STATE_HOME",
        "XDG_CACHE_HOME",
        "XDG_CONFIG_HOME",
        "TMPDIR",
    ] {
        grep.env(name, &vault);
    }
    let _grep = Worker::start(
        grep.arg("--config")
            .arg(config)
            .stdout(Stdio::null())
            .stderr(Stdio::null()),
    );
    let _bridge = Worker::start(
        Command::new("socat")
            .arg(format!(
                "UNIX-LISTEN:{},mode=0600,fork",
                vault.join("g.sock").display()
            ))
            .arg("TCP:127.0.0.1:9419"),
    );
    let mut meaning = Worker::start(
        Command::new(std::env::var_os("MEANING_PYTHON").unwrap())
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../deploy/meaning-search/worker.py"
            ))
            .arg(&vault)
            .arg(std::env::var_os("MEANING_MODEL").unwrap()),
    );
    let (url, stop, _) = start_files(files).await;
    let mut client = Client::connect(&url, ANNA_TOKEN, Protocol::New).await;
    let ready = Instant::now();
    loop {
        let (value, _, _) = client.tool("search", json!({"text":cases[0].2})).await;
        if value["grepmesh"] == "available"
            && value["meaning_search"] == "available"
            && value["matters"][0]["id"] == cases[0].0
            && value["meaning_matches"][0] != cases[0].0
        {
            break;
        }
        assert!(
            ready.elapsed() < Duration::from_secs(30),
            "engines not ready: {value}"
        );
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    for enabled in [true, false] {
        if !enabled {
            meaning.stop();
        }
        let mut top1 = 0;
        let mut top5 = 0;
        let mut times = vec![];
        for (expected, kind, query) in &cases {
            let at = Instant::now();
            let (value, error, _) = client.tool("search", json!({"text": query})).await;
            times.push(at.elapsed().as_millis());
            assert!(!error, "{value}");
            assert_eq!(value["grepmesh"], "available", "{value}");
            assert_eq!(
                value["meaning_search"],
                if enabled { "available" } else { "unavailable" },
                "{value}"
            );
            if !enabled {
                assert!(
                    value["warnings"]
                        .to_string()
                        .contains("meaning search is unavailable")
                );
            }
            let ids: Vec<_> = value["matters"]
                .as_array()
                .unwrap()
                .iter()
                .map(|m| &m["id"])
                .collect();
            let first = ids.first().is_some_and(|id| *id == expected);
            let found = ids.iter().take(5).any(|id| *id == expected);
            if *kind == "L" {
                assert!(
                    first,
                    "literal GrepMesh hit missing for {expected}: {value}"
                );
                assert!(
                    !value["meaning_matches"]
                        .as_array()
                        .unwrap()
                        .contains(&json!(expected))
                );
            }
            top1 += usize::from(first);
            top5 += usize::from(found);
            if !first {
                println!(
                    "meaning={enabled} expected={expected} top1={:?} in_top5={found}",
                    ids.first()
                );
            }
        }
        times.sort_unstable();
        println!(
            "meaning={enabled} top1={top1}/30 top5={top5}/30 p50={}ms p95={}ms max={}ms",
            times[14], times[28], times[29]
        );
    }
    stop.cancel();
}
