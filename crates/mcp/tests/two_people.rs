//! Two invented people over real HTTP, once with the old protocol
//! (`initialize`) and once with 2026-07-28: each works with own and shared
//! matters, and nothing of the other's private ones shows in any tool.

use exmanager_core::matters::{Matter, MatterId, Party, State, Wait};
use exmanager_core::people::{Directory, Group, GroupId, Membership, Person, PersonId, Role};
use exmanager_mcp::book::{Book, Find};
use exmanager_mcp::callers::Callers;
use exmanager_mcp::files::Files;
use matters_in_files::{Document, Record, record_to_text};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

const ANNA_TOKEN: &str = "anna-token-invented-0001";
const BORIS_TOKEN: &str = "boris-token-invented-0002";

fn id(text: &str) -> PersonId {
    PersonId(text.into())
}

fn matter(key: &str, title: &str, watcher: &str, within: Option<&str>, viewers: &[&str]) -> Matter {
    Matter {
        id: MatterId(key.into()),
        title: title.into(),
        within: within.map(|w| MatterId(w.into())),
        waits_for: vec![],
        doer: Party::Person(id(watcher)),
        needed_by: Party::Person(id(watcher)),
        watcher: id(watcher),
        viewers: viewers.iter().map(|v| id(v)).collect(),
        due: None,
        source: Some(format!("{key}-source")),
        state: State::Open,
    }
}

fn find(key: &str, person: &str, text: &str, at: i64) -> Find {
    Find {
        id: key.into(),
        person: id(person),
        text: text.into(),
        source: format!("{key}-chat"),
        found_at: at,
        answer: None,
    }
}

/// Every private thing of Anna holds "anna-secret" or "Anna secret", of
/// Boris "boris-secret" or "Boris secret", in its id, title or source.
fn book() -> Book {
    let mut shared = matter("shared-office", "Move the office", "anna", None, &["boris"]);
    shared.waits_for = vec![Wait::Matter(MatterId("anna-secret-top".into()))];
    let member = |person: &str| Membership {
        person: id(person),
        group: GroupId("pair".into()),
        role: Role::Member,
        since: 0,
        until: None,
    };
    let person = |key: &str, name: &str| Person {
        id: id(key),
        name: name.into(),
        addresses: vec![],
    };
    Book {
        directory: Directory {
            people: vec![
                person("anna", "Anna Invented"),
                person("boris", "Boris Invented"),
            ],
            groups: vec![Group {
                id: GroupId("pair".into()),
                name: "Pair".into(),
                within: None,
            }],
            memberships: vec![member("anna"), member("boris")],
        },
        matters: vec![
            matter(
                "anna-secret-top",
                "Anna secret gift plan",
                "anna",
                None,
                &[],
            ),
            matter(
                "anna-secret-sub",
                "Anna secret shop",
                "anna",
                Some("anna-secret-top"),
                &[],
            ),
            shared,
            matter(
                "anna-secret-budget",
                "Anna secret budget",
                "anna",
                Some("shared-office"),
                &[],
            ),
            matter("boris-secret-top", "Boris secret party", "boris", None, &[]),
            matter(
                "hall",
                "Book the hall",
                "boris",
                Some("boris-secret-top"),
                &["anna"],
            ),
        ],
        finds: vec![
            find(
                "anna-secret-find",
                "anna",
                "Anna secret call the plumber",
                1,
            ),
            find("boris-secret-find-1", "boris", "Boris secret buy a cake", 2),
            find(
                "boris-secret-find-2",
                "boris",
                "Boris secret send the invite",
                3,
            ),
        ],
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Protocol {
    Old,
    New,
}

struct Client {
    http: reqwest::Client,
    url: String,
    token: String,
    protocol: Protocol,
    /// Every raw body this client received.
    seen: Vec<String>,
}

fn parse_body(body: &str) -> Value {
    if let Ok(value) = serde_json::from_str(body) {
        return value;
    }
    let data = body
        .lines()
        .filter_map(|line| line.strip_prefix("data:"))
        .map(str::trim)
        .find(|data| !data.is_empty())
        .unwrap_or_else(|| panic!("no JSON in body: {body}"));
    serde_json::from_str(data).expect("SSE data is JSON")
}

impl Client {
    async fn post(&mut self, method: &str, name: Option<&str>, mut params: Value) -> (u16, Value) {
        let mut request = self
            .http
            .post(&self.url)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/event-stream")
            .header("Authorization", format!("Bearer {}", self.token));
        match self.protocol {
            Protocol::Old if method != "initialize" => {
                request = request.header("MCP-Protocol-Version", "2025-11-25");
            }
            Protocol::Old => {}
            Protocol::New => {
                params["_meta"] = json!({
                    "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                    "io.modelcontextprotocol/clientInfo": {"name": "test", "version": "1"},
                    "io.modelcontextprotocol/clientCapabilities": {}
                });
                request = request
                    .header("MCP-Protocol-Version", "2026-07-28")
                    .header("Mcp-Method", method);
                if let Some(name) = name {
                    request = request.header("Mcp-Name", name);
                }
            }
        }
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        let response = request.json(&body).send().await.expect("request is sent");
        let status = response.status().as_u16();
        let text = response.text().await.expect("body is read");
        self.seen.push(text.clone());
        let value = if text.is_empty() {
            Value::Null
        } else {
            parse_body(&text)
        };
        (status, value)
    }

    async fn connect(url: &str, token: &str, protocol: Protocol) -> Self {
        let mut client = Client {
            http: reqwest::Client::new(),
            url: url.into(),
            token: token.into(),
            protocol,
            seen: vec![],
        };
        if protocol == Protocol::Old {
            let params = json!({
                "protocolVersion": "2025-11-25",
                "capabilities": {},
                "clientInfo": {"name": "old-client", "version": "1"}
            });
            let (status, value) = client.post("initialize", None, params).await;
            assert_eq!(status, 200, "{value}");
            assert_eq!(value["result"]["protocolVersion"], "2025-11-25");
        }
        client
    }

    /// A tool call: its first text block as JSON or text, whether it was an
    /// error, and the hint block if any.
    async fn tool(&mut self, name: &str, args: Value) -> (Value, bool, Option<String>) {
        let params = json!({"name": name, "arguments": args});
        let (status, value) = self.post("tools/call", Some(name), params).await;
        assert_eq!(status, 200, "{name}: {value}");
        let result = &value["result"];
        assert!(result.is_object(), "{name}: {value}");
        let texts: Vec<&str> = result["content"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|block| block["text"].as_str())
            .collect();
        let first = serde_json::from_str(texts[0]).unwrap_or_else(|_| Value::from(texts[0]));
        let error = result["isError"].as_bool().unwrap_or(false);
        (first, error, texts.get(1).map(|hint| hint.to_string()))
    }

    /// The text of a refusal, with the asked id replaced, so a hidden and a
    /// missing matter can be compared.
    async fn refusal(&mut self, name: &str, args: Value, asked: &str) -> String {
        let (value, error, _) = self.tool(name, args).await;
        assert!(error, "{name} should be refused: {value}");
        value.as_str().unwrap().replace(asked, "ID")
    }
}

fn ids(value: &Value) -> BTreeSet<String> {
    value["matters"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["id"].as_str().unwrap().to_owned())
        .collect()
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| s.to_string()).collect()
}

/// One person works through every tool; returns what they received.
async fn work(url: &str, who: &str, protocol: Protocol, first: bool) -> Vec<String> {
    let (token, own_top, own_find, other_top, other_find, waiting) = match who {
        "anna" => (
            ANNA_TOKEN,
            "anna-secret-top",
            "anna-secret-find",
            "boris-secret-top",
            "boris-secret-find-1",
            1,
        ),
        _ => (
            BORIS_TOKEN,
            "boris-secret-top",
            "boris-secret-find-2",
            "anna-secret-top",
            "anna-secret-find",
            2,
        ),
    };
    let mut c = Client::connect(url, token, protocol).await;
    let (_, tools) = c.post("tools/list", None, json!({})).await;
    let tools = tools["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 11);
    assert!(tools.iter().any(|tool| tool["name"] == "occasion"));

    let (list, _, hint) = c.tool("list_matters", json!({})).await;
    let expected = match who {
        "anna" => set(&[
            "anna-secret-top",
            "anna-secret-sub",
            "shared-office",
            "anna-secret-budget",
            "hall",
        ]),
        _ => set(&["shared-office", "boris-secret-top", "hall"]),
    };
    assert!(ids(&list).is_superset(&expected), "{who}: {list}");
    assert_eq!(list["count"].as_u64().unwrap() as usize, ids(&list).len());
    if first {
        assert!(hint.unwrap().starts_with(&format!("{waiting} find")));
    }

    let (shared, error, _) = c.tool("read_matter", json!({"id": "shared-office"})).await;
    assert!(!error);
    let (_, error, _) = c.tool("read_matter", json!({"id": own_top})).await;
    assert!(!error);
    let (hall, _, _) = c.tool("read_matter", json!({"id": "hall"})).await;
    if who == "anna" {
        assert_eq!(shared["open_sub_matters"].as_u64(), Some(1));
        assert_eq!(shared["waits_for"].as_array().unwrap().len(), 1);
        assert_eq!(hall["path"], json!([]));
    } else {
        assert_eq!(shared["waits_for"], json!([]));
        assert_eq!(hall["path"][0]["id"], "boris-secret-top");
    }

    let missing = c
        .refusal("read_matter", json!({"id": "no-such"}), "no-such")
        .await;
    for (tool, args) in [
        ("read_matter", json!({"id": other_top})),
        ("list_matters", json!({"within": other_top})),
        ("change_matter", json!({"id": other_top, "title": "x"})),
        ("change_matter", json!({"id": other_top, "state": "done"})),
        ("split_matter", json!({"id": other_top, "steps": ["x"]})),
        ("add_matter", json!({"title": "x", "within": other_top})),
        (
            "change_matter",
            json!({"id": "shared-office", "move_to": other_top}),
        ),
        ("finds", json!({"answer": other_find, "yes": true})),
    ] {
        let asked = if tool == "finds" {
            other_find
        } else {
            other_top
        };
        assert_eq!(
            c.refusal(tool, args, asked).await,
            missing,
            "{tool} on a hidden one"
        );
    }

    let (found, _, _) = c.tool("search", json!({"text": "secret"})).await;
    let marker = format!("{who}-secret");
    assert!(
        found["matters"]
            .as_array()
            .unwrap()
            .iter()
            .all(|m| m["title"].as_str().unwrap().to_lowercase().starts_with(who)),
        "{found}"
    );
    assert!(!ids(&found).is_empty());
    let (people, _, _) = c.tool("people", json!({})).await;
    assert_eq!(people.as_array().unwrap().len(), 2);
    let (finds, _, _) = c.tool("finds", json!({})).await;
    if first {
        assert_eq!(finds.as_array().unwrap().len(), waiting);
    }

    // Own work: add, split, move, close, undo; and change the shared one.
    let title = format!("{marker} new matter {protocol:?}");
    let (added, error, _) = c
        .tool(
            "add_matter",
            json!({"title": title, "within": "shared-office"}),
        )
        .await;
    assert!(!error, "{added}");
    let new_id = added["changed"][0]["id"].as_str().unwrap().to_owned();
    let (split, _, _) = c
        .tool(
            "split_matter",
            json!({"id": new_id, "steps": [format!("{marker} step")]}),
        )
        .await;
    assert_eq!(split["changed"][0]["path"].as_array().unwrap().len(), 2);
    let (moved, _, _) = c
        .tool("change_matter", json!({"id": new_id, "move_to_top": true}))
        .await;
    assert_eq!(moved["changed"][0]["path"], json!([]));
    let (closed, _, _) = c
        .tool("change_matter", json!({"id": new_id, "state": "done"}))
        .await;
    assert_eq!(closed["warnings"].as_array().unwrap().len(), 1);
    let (undone, error, _) = c.tool("undo_last", json!({})).await;
    assert!(!error, "{undone}");
    assert_eq!(undone["undone"][0]["state"], "open");
    let rename = json!({"id": "shared-office", "title": format!("Move the office ({who})")});
    let (_, error, _) = c.tool("change_matter", rename).await;
    assert!(!error);
    let (answered, error, _) = c
        .tool("finds", json!({"answer": own_find, "yes": true}))
        .await;
    assert!(!error, "{answered}");
    let (again, _, _) = c
        .tool("finds", json!({"answer": own_find, "yes": true}))
        .await;
    assert_eq!(again["changed"], json!([]));
    c.seen
}

struct InventedCallers;

impl Callers for InventedCallers {
    fn who(&self, headers: &http::HeaderMap) -> Option<PersonId> {
        match headers
            .get(http::header::AUTHORIZATION)?
            .to_str()
            .ok()?
            .strip_prefix("Bearer ")?
        {
            ANNA_TOKEN => Some(id("anna")),
            BORIS_TOKEN => Some(id("boris")),
            _ => None,
        }
    }
}

fn seed(root: &std::path::Path) -> Files {
    let files = Files::open(root).unwrap();
    let fixture = book();
    fn write<T: Record>(folder: &std::path::Path, record: T) {
        let path = folder.join(format!("{}.md", record.id()));
        std::fs::write(path, record_to_text(&Document::new(record)).unwrap()).unwrap();
    }
    for person in ["anna", "boris"] {
        for leaf in ["matters", "finds"] {
            std::fs::create_dir_all(root.join("private").join(person).join(leaf)).unwrap();
        }
    }
    for matter in fixture.matters {
        let folder = if matter.viewers.is_empty() {
            root.join("private").join(&matter.watcher.0).join("matters")
        } else {
            root.join("shared")
        };
        write(&folder, matter);
    }
    for find in fixture.finds {
        write(
            &root.join("private").join(&find.person.0).join("finds"),
            find,
        );
    }
    for person in fixture.directory.people {
        write(&root.join("directory/people"), person);
    }
    for group in fixture.directory.groups {
        write(&root.join("directory/groups"), group);
    }
    std::fs::write(
        root.join("directory/memberships.json"),
        serde_json::to_vec(&fixture.directory.memberships).unwrap(),
    )
    .unwrap();
    files
}

async fn start() -> (String, CancellationToken, tempfile::TempDir) {
    let temp = tempfile::tempdir().unwrap();
    let (url, stop, _) = start_files(seed(temp.path())).await;
    (url, stop, temp)
}

async fn start_files(files: Files) -> (String, CancellationToken, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let stop = CancellationToken::new();
    let router = exmanager_mcp::server::mcp_router(
        files,
        Arc::new(InventedCallers),
        http::HeaderValue::from_static("Bearer"),
        stop.clone(),
    );
    let shutdown = stop.clone();
    let handle = tokio::spawn(async move {
        axum::serve(listener, router)
            .with_graceful_shutdown(shutdown.cancelled_owned())
            .await
            .unwrap();
    });
    (url, stop, handle)
}

async fn two_people_keep_their_secrets(protocol: Protocol) {
    let (url, stop, _temp) = start().await;
    let rounds = [
        ("anna", "boris", true),
        ("boris", "anna", true),
        ("anna", "boris", false),
    ];
    for (who, other, first) in rounds {
        let seen = work(&url, who, protocol, first).await.join("\n");
        for marker in [
            format!("{other}-secret"),
            format!("{}secret", capital(other)),
        ] {
            assert!(
                !seen.contains(&marker),
                "{who} saw {marker} over {protocol:?}"
            );
        }
        assert!(seen.contains(&format!("{who}-secret")));
    }
    stop.cancel();
}

fn capital(name: &str) -> String {
    let mut chars = name.chars();
    let first = chars.next().unwrap().to_ascii_uppercase();
    format!("{first}{} ", chars.as_str())
}

#[tokio::test]
async fn two_people_over_the_old_protocol() {
    two_people_keep_their_secrets(Protocol::Old).await;
}

#[tokio::test]
async fn two_people_over_the_2026_protocol() {
    two_people_keep_their_secrets(Protocol::New).await;
}

#[tokio::test]
async fn an_unknown_token_gets_nothing() {
    let (url, stop, _temp) = start().await;
    for protocol in [Protocol::Old, Protocol::New] {
        for token in ["unknown-token-invented-9", ""] {
            let mut c = Client {
                http: reqwest::Client::new(),
                url: url.clone(),
                token: token.into(),
                protocol,
                seen: vec![],
            };
            let init = json!({"protocolVersion": "2025-11-25", "capabilities": {},
                "clientInfo": {"name": "x", "version": "1"}});
            assert_eq!(c.post("initialize", None, init).await.0, 401);
            assert_eq!(c.post("tools/list", None, json!({})).await.0, 401);
            let call = json!({"name": "list_matters", "arguments": {}});
            assert_eq!(
                c.post("tools/call", Some("list_matters"), call).await.0,
                401
            );
            assert!(c.seen.iter().all(String::is_empty), "{:?}", c.seen);
        }
    }
    stop.cancel();
}

#[tokio::test]
async fn restarted_http_server_uses_files_and_keeps_private_bytes_in_the_vault() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let files = seed(root);
    let (url, stop, handle) = start_files(files).await;
    let mut anna = Client::connect(&url, ANNA_TOKEN, Protocol::New).await;
    let mut boris = Client::connect(&url, BORIS_TOKEN, Protocol::New).await;
    let (created, err, _) = anna
        .tool(
            "add_matter",
            json!({
                "title":"Invented private marker 001", "doer":"person:boris"
            }),
        )
        .await;
    assert!(!err, "{created}");
    assert_eq!(
        created["warnings"][0],
        "boris does not see this matter; share it?"
    );
    let key = created["changed"][0]["id"].as_str().unwrap();
    let (changed, err, _) = anna
        .tool(
            "change_matter",
            json!({
                "id":key, "title":"Invented shared result", "share_with":["boris"]
            }),
        )
        .await;
    assert!(!err, "{changed}");
    let (_, err, _) = boris.tool("read_matter", json!({"id":key})).await;
    assert!(!err);
    let (changed, err, _) = boris
        .tool(
            "change_matter",
            json!({
                "id":key, "title":"Invented shared edit by Boris"
            }),
        )
        .await;
    assert!(!err, "{changed}");
    let (changed, err, _) = anna
        .tool(
            "change_matter",
            json!({
                "id":key, "title":"Invented private marker 002", "unshare":["boris"]
            }),
        )
        .await;
    assert!(!err, "{changed}");
    let reason = json!({"id":key, "reason":"invented due date", "agent":"one", "action":"claim"});
    let (claimed, err, _) = anna.tool("occasion", reason.clone()).await;
    assert!(!err, "{claimed}");
    assert_eq!(claimed["speak"], true);
    let (_, err, _) = boris.tool("occasion", reason.clone()).await;
    assert!(err);
    let (said, err, _) = anna
        .tool(
            "occasion",
            json!({
                "id":key, "reason":"invented due date", "agent":"one", "action":"said",
                "to":"anna", "text":"Invented message"
            }),
        )
        .await;
    assert!(!err, "{said}");
    let (answered, err, _) = anna
        .tool(
            "occasion",
            json!({
                "id":key, "reason":"invented due date", "action":"answered",
                "to":"anna", "text":"Invented reply"
            }),
        )
        .await;
    assert!(!err, "{answered}");
    stop.cancel();
    handle.await.unwrap();

    let (url, stop, handle) = start_files(Files::open(root).unwrap()).await;
    let mut anna = Client::connect(&url, ANNA_TOKEN, Protocol::New).await;
    let mut boris = Client::connect(&url, BORIS_TOKEN, Protocol::New).await;
    let (loaded, err, _) = anna.tool("read_matter", json!({"id":key})).await;
    assert!(!err, "{loaded}");
    assert_eq!(loaded["title"], "Invented private marker 002");
    let revision = loaded["revision"].as_str().unwrap().to_owned();
    let legacy_history = root.join("private/anna/matters/.history");
    let prepared = json!({"file":"anna-secret-top.md","before":"previous","after":"interrupted"});
    std::fs::write(legacy_history.join("pending.json"), prepared.to_string()).unwrap();
    let mut retry = reason;
    retry["agent"] = json!("two");
    let (seen, err, _) = anna.tool("occasion", retry).await;
    assert!(!err, "{seen}");
    assert_eq!(seen["speak"], false);
    assert!(
        anna.seen
            .last()
            .unwrap()
            .contains("prepared change stays readable")
    );
    assert_eq!(seen["standing"]["Said"]["answer"], "Invented reply");

    let marker = |p: &std::path::Path| assert_no_bytes(p, b"Invented private marker");
    marker(&root.join("shared"));
    marker(&root.join("private/boris"));
    assert_no_bytes(
        &root.join("private/boris"),
        b"Invented shared edit by Boris",
    );
    let (_, err, _) = boris.tool("undo_last", json!({})).await;
    assert!(err); // His latest edit is on a matter he no longer sees.

    let path = root.join("private/anna/matters").join(format!("{key}.md"));
    let original = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, original.replace("marker 002", "marker handwritten")).unwrap();
    let (loaded, err, _) = anna.tool("read_matter", json!({"id":key})).await;
    assert!(!err, "{loaded}");
    assert_eq!(loaded["title"], "Invented private marker handwritten");
    let (stale, err, _) = anna
        .tool(
            "change_matter",
            json!({
                "id":key, "title":"Would overwrite the hand edit", "if_revision":revision
            }),
        )
        .await;
    assert!(err && stale.to_string().contains("Conflict"), "{stale}");
    let (conflict, err, _) = anna.tool("undo_last", json!({})).await;
    assert!(
        err && conflict.to_string().contains("changed on disk"),
        "{conflict}"
    );
    std::fs::write(path, original).unwrap();
    let (undone, err, _) = anna.tool("undo_last", json!({})).await;
    assert!(!err, "{undone}");
    assert_eq!(
        undone["undone"][0]["title"],
        "Invented shared edit by Boris"
    );
    marker(&root.join("shared"));

    std::fs::write(
        root.join("private/anna/matters/unreadable-anna.md"),
        "---\nbroken",
    )
    .unwrap();
    anna.tool("list_matters", json!({})).await;
    boris.tool("list_matters", json!({})).await;
    assert!(anna.seen.last().unwrap().contains("unreadable-anna"));
    assert!(!boris.seen.last().unwrap().contains("unreadable-anna"));
    std::fs::rename(root.join("private/anna"), root.join("closed-vault")).unwrap();
    let (loaded, err, _) = anna.tool("read_matter", json!({"id":key})).await;
    assert!(!err, "{loaded}");
    assert!(
        anna.seen
            .last()
            .unwrap()
            .contains("private folder is unavailable")
    );
    let (_, err, _) = boris
        .tool("read_matter", json!({"id":"boris-secret-top"}))
        .await;
    assert!(!err);
    stop.cancel();
    handle.await.unwrap();
}

fn assert_no_bytes(path: &std::path::Path, secret: &[u8]) {
    for entry in std::fs::read_dir(path).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            assert_no_bytes(&path, secret);
        } else {
            let bytes = std::fs::read(&path).unwrap();
            assert!(
                !bytes.windows(secret.len()).any(|part| part == secret),
                "{path:?}"
            );
        }
    }
}
