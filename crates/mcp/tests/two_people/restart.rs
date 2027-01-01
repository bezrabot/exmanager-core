use super::*;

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

#[tokio::test]
async fn agents_get_each_reminder_once_across_a_restart() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let files = seed(root);
    let (url, stop, handle) = start_files(files).await;
    let mut one = Client::connect(&url, ANNA_TOKEN, Protocol::New).await;
    let mut two = Client::connect(&url, ANNA_TOKEN, Protocol::Old).await;
    let mut boris = Client::connect(&url, BORIS_TOKEN, Protocol::New).await;
    let (_, tools) = one.post("tools/list", None, json!({})).await;
    assert!(
        tools["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| {
                tool["name"] == "what_to_say_now"
                    && tool["inputSchema"]["required"] == json!(["agent"])
            })
    );
    for (client, cases) in [
        (
            &mut one,
            ["anna-secret-top", "anna-secret-budget"].as_slice(),
        ),
        (&mut boris, ["boris-secret-top"].as_slice()),
    ] {
        for case in cases {
            let (changed, error, _) = client
                .tool("change_matter", json!({"id":case, "due":NOON}))
                .await;
            assert!(!error, "{changed}");
        }
    }
    let (outside, error, _) = one
        .tool(
            "add_matter",
            json!({
                "title": "Invented counterparty promise",
                "doer": "person:invented-outsider",
                "due": NOON + 86_400_000
            }),
        )
        .await;
    assert!(!error, "{outside}");
    let outside = outside["changed"][0]["id"].as_str().unwrap();

    let (a, b) = tokio::join!(
        one.tool("what_to_say_now", json!({"agent":"one"})),
        two.tool("what_to_say_now", json!({"agent":"two"})),
    );
    assert!(!a.1 && !b.1, "{a:?} {b:?}");
    let (answered, empty, agent, winner) = if a.0["reminders"] == json!([]) {
        (b.0, a.0, "two", &mut two)
    } else {
        (a.0, b.0, "one", &mut one)
    };
    assert_eq!(empty["reminders"], json!([]));
    let (empty, error, _) = winner.tool("what_to_say_now", json!({"agent":agent})).await;
    assert!(!error, "{empty}");
    assert_eq!(empty["reminders"], json!([]));
    let reminders = answered["reminders"].as_array().unwrap();
    assert_eq!(reminders.len(), 3);
    assert_eq!(
        reminders
            .iter()
            .map(|r| r["id"].as_str().unwrap().to_owned())
            .collect::<BTreeSet<_>>(),
        set(&["anna-secret-top", "anna-secret-budget", outside])
    );
    let ask = reminders.iter().find(|r| r["id"] == outside).unwrap();
    assert_eq!(ask["to"], "invented-outsider");
    assert_eq!(ask["confirm_by"], "anna");
    let due = reminders
        .iter()
        .find(|r| r["id"] == "anna-secret-top")
        .unwrap();
    assert_eq!(due["kind"], "due_today");
    let (said, error, _) = winner
        .tool(
            "occasion",
            json!({
                "action":"said", "agent":agent, "id":due["id"], "reason":due["reason"],
                "to":due["to"], "text":"Invented reminder already spoken"
            }),
        )
        .await;
    assert!(!error, "{said}");

    let (own, error, _) = boris.tool("what_to_say_now", json!({"agent":"one"})).await;
    assert!(!error, "{own}");
    assert_eq!(own["reminders"].as_array().unwrap().len(), 1);
    assert_eq!(own["reminders"][0]["id"], "boris-secret-top");
    assert!(
        boris
            .seen
            .iter()
            .all(|body| !body.contains("anna-secret") && !body.contains(outside))
    );
    for client in [&one, &two] {
        assert!(
            client
                .seen
                .iter()
                .all(|body| !body.contains("boris-secret"))
        );
    }
    stop.cancel();
    handle.await.unwrap();

    let (url, stop, handle) = start_files(Files::open(root).unwrap()).await;
    for (token, agent) in [
        (ANNA_TOKEN, "one"),
        (ANNA_TOKEN, "two"),
        (BORIS_TOKEN, "one"),
    ] {
        let mut client = Client::connect(&url, token, Protocol::New).await;
        let (empty, error, _) = client.tool("what_to_say_now", json!({"agent":agent})).await;
        assert!(!error, "{empty}");
        assert_eq!(empty["reminders"], json!([]));
    }
    stop.cancel();
    handle.await.unwrap();
}

#[tokio::test]
async fn undo_skips_set_aside_attempts_and_reports_them_once_without_paths() {
    use matters_in_files::batch::{Batch, Replacement, read_json, write_json};

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let (url, stop, handle) = start_files(seed(root)).await;
    let mut anna = Client::connect(&url, ANNA_TOKEN, Protocol::New).await;
    let history = root.join("private/anna/.history");
    for (case, title) in [
        ("anna-secret-top", "Invented earlier edit"),
        ("anna-secret-budget", "Invented later edit"),
        ("anna-secret-sub", "Invented interrupted edit"),
    ] {
        let (change, error, _) = anna
            .tool("change_matter", json!({"id":case, "title":title}))
            .await;
        assert!(!error, "{change}");
    }
    let applied = |number| {
        std::fs::read_dir(&history)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| {
                path.to_string_lossy()
                    .ends_with(&format!("-{number}.applied.json"))
            })
            .unwrap()
    };
    // Crash during forward commit, then a different edit on disk.
    let third = applied(3);
    let batch: Batch = read_json(&third).unwrap().unwrap();
    std::fs::rename(&third, history.join("mcp-pending.json")).unwrap();
    let target = root.join(&batch.changes[0].file);
    let hand_edit = batch.changes[0]
        .after
        .as_ref()
        .unwrap()
        .replace("interrupted edit", "hand edit");
    std::fs::write(&target, &hand_edit).unwrap();

    // A previous undo intent was set aside, too. Its original edit remains.
    let second = applied(2);
    let batch: Batch = read_json(&second).unwrap().unwrap();
    let undo = Batch {
        key: format!("{}-undo", batch.key),
        changes: vec![Replacement {
            before: Some("invented conflicting bytes".into()),
            ..batch.undo[0].clone()
        }],
        undo: vec![],
    };
    let kept_undo = history.join(format!("mcp-{}.set-aside.json", undo.key));
    write_json(&kept_undo, &undo, false).unwrap();
    let kept_bytes = std::fs::read(&kept_undo).unwrap();
    let kept_edit = third.with_file_name(
        third
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .replace(".applied.", ".set-aside."),
    );

    let (undone, error, _) = anna.tool("undo_last", json!({})).await;
    assert!(!error, "{undone}");
    assert_eq!(undone["undone"][0]["title"], "Anna secret gift plan");
    let warning = "prepared change stays readable";
    let response = anna.seen.last().unwrap();
    assert!(response.contains(warning), "{response}");
    assert!(!response.contains(root.to_str().unwrap()), "{response}");
    assert_eq!(std::fs::read_to_string(&target).unwrap(), hand_edit);
    let kept_edit_bytes = std::fs::read(&kept_edit).unwrap();
    anna.tool("list_matters", json!({})).await;
    assert!(!anna.seen.last().unwrap().contains(warning));
    stop.cancel();
    handle.await.unwrap();

    let (url, stop, handle) = start_files(Files::open(root).unwrap()).await;
    let mut anna = Client::connect(&url, ANNA_TOKEN, Protocol::New).await;
    let (nothing, error, _) = anna.tool("undo_last", json!({})).await;
    assert!(error && nothing.to_string().contains("nothing to undo"));
    assert!(!anna.seen.last().unwrap().contains(warning));
    assert_eq!(std::fs::read(kept_undo).unwrap(), kept_bytes);
    assert_eq!(std::fs::read(kept_edit).unwrap(), kept_edit_bytes);
    stop.cancel();
    handle.await.unwrap();
}

#[tokio::test]
async fn inner_pass_posts_once_and_reviews_only_the_persons_allowed_chat() {
    use exmanager_mcp::messages::{Message, decide, defer};

    let temp = tempfile::tempdir().unwrap();
    let files = seed(temp.path());
    let owner = id("anna");
    let message = |chat: &str| Message {
        chat: chat.into(),
        link: format!("https://chat.invalid/{chat}/1"),
        author: "invented-sender".into(),
        at: NOON,
        text: format!("invented message in {chat}"),
        matter: Some("shared-office".into()),
    };
    decide(&files, &owner, "allowed", true, "work").unwrap();
    defer(&files, &owner, &message("allowed")).unwrap();
    defer(&files, &owner, &message("undecided")).unwrap();

    let (url, stop, handle) = start_files(files).await;
    let mut inner = Client::connect(&url, ANNA_TOKEN, Protocol::New).await;
    let mut outer = Client::connect(&url, ANNA_TOKEN, Protocol::Old).await;
    let mut other = Client::connect(&url, BORIS_TOKEN, Protocol::New).await;
    let (result, error, _) = inner
        .tool(
            "add_matter",
            json!({
                "title": "Invented due reminder",
                "doer": "person:invented-outsider",
                "due": NOON - 86_400_000
            }),
        )
        .await;
    assert!(!error, "{result}");
    let matter = &result["changed"][0]["id"];

    let args = json!({"agent":"inner", "post_to_inbox":true});
    for count in [1, 0] {
        let (posted, error, _) = inner.tool("what_to_say_now", args.clone()).await;
        assert!(!error, "{posted}");
        assert_eq!(posted["posted"].as_array().unwrap().len(), count);
    }
    let (inbox, error, _) = outer.tool("reminder_inbox", json!({})).await;
    assert!(!error, "{inbox}");
    assert_eq!(inbox["reminders"].as_array().unwrap().len(), 1);
    let reminder = &inbox["reminders"][0];
    assert_eq!(reminder["id"], *matter);
    assert_eq!(
        inner.tool("list_matters", json!({})).await.0["person"],
        "anna"
    );
    assert_eq!(reminder["agent"], "inner");
    let (competing, error, _) = outer
        .tool(
            "occasion",
            json!({
                "id":matter, "reason":reminder["reason"], "action":"claim", "agent":"outer"
            }),
        )
        .await;
    assert!(!error, "{competing}");
    assert_eq!(competing["speak"], false);
    let (suggestions, error, _) = outer
        .tool("what_to_say_now", json!({"agent":"outer"}))
        .await;
    assert!(!error, "{suggestions}");
    assert_eq!(suggestions["reminders"].as_array().unwrap().len(), 1);
    assert_eq!(suggestions["reminders"][0]["confirm_by"], "anna");
    assert_eq!(
        other.tool("reminder_inbox", json!({})).await.0["reminders"],
        json!([])
    );

    assert_eq!(
        other.tool("review_chat_messages", json!({})).await.0["messages"],
        json!([])
    );
    let (pending, error, _) = inner.tool("review_chat_messages", json!({})).await;
    assert!(!error, "{pending}");
    assert_eq!(pending["messages"].as_array().unwrap().len(), 1);
    assert_eq!(pending["person"], "anna");
    assert_eq!(pending["messages"][0]["chat"], "allowed");
    assert_eq!(
        pending["messages"][0]["matter"],
        json!(["anna", "shared-office"])
    );
    let args = json!({
        "link":pending["messages"][0]["link"],
        "promises":["Invented promise from the approved chat"]
    });
    let (finished, error, _) = outer.tool("review_chat_messages", args.clone()).await;
    assert!(!error, "{finished}");
    assert_eq!(finished["found"], 1);
    assert_eq!(inner.tool("review_chat_messages", args).await.0["found"], 0);
    assert_eq!(
        inner.tool("review_chat_messages", json!({})).await.0["messages"],
        json!([])
    );
    stop.cancel();
    handle.await.unwrap();
}

#[tokio::test]
async fn only_the_watcher_gets_an_unsent_draft_for_an_overdue_outside_matter() {
    let temp = tempfile::tempdir().unwrap();
    let (url, stop, handle) = start_files(seed(temp.path())).await;
    let mut anna = Client::connect(&url, ANNA_TOKEN, Protocol::New).await;
    let mut boris = Client::connect(&url, BORIS_TOKEN, Protocol::New).await;
    let (created, err, _) = anna
        .tool(
            "add_matter",
            json!({
                "title":"Invented blue parcel", "doer":"person:invented-outsider",
                "due":NOON-1
            }),
        )
        .await;
    assert!(!err, "{created}");
    let id = created["changed"][0]["id"].as_str().unwrap();

    let (shared, err, _) = anna
        .tool("change_matter", json!({"id":id,"share_with":["boris"]}))
        .await;
    assert!(!err, "{shared}");
    let args = json!({"agent":"counterparty-reminders","counterparty_drafts":true});
    for agent in ["counterparty-reminders", "another-invented-agent"] {
        let (listed, err, _) = anna
            .tool(
                "what_to_say_now",
                json!({"agent":agent,"counterparty_drafts":true}),
            )
            .await;
        assert!(!err, "{listed}");
        assert_eq!(listed["person"], "anna");
        let draft = &listed["drafts"][0];
        assert_eq!(draft["id"], id);
        assert_eq!(draft["to"], "invented-outsider");
        assert_eq!(draft["confirm_by"], "anna");
        let text = draft["text"].as_str().unwrap();
        assert!(text.contains("пожалуйста") && text.contains("Invented blue parcel"));
    }
    let (other, err, _) = boris.tool("what_to_say_now", args.clone()).await;
    assert!(!err, "{other}");
    assert_eq!(other["drafts"], json!([]));
    let (changed, err, _) = anna
        .tool("change_matter", json!({"id":id,"state":"done"}))
        .await;
    assert!(!err, "{changed}");
    let (closed, err, _) = anna.tool("what_to_say_now", args).await;
    assert!(!err, "{closed}");
    assert_eq!(closed["drafts"], json!([]));
    stop.cancel();
    handle.await.unwrap();
}

#[tokio::test]
async fn reminder_tap_survives_undo_without_closing_again() {
    let temp = tempfile::tempdir().unwrap();
    let (url, stop, handle) = start_files(seed(temp.path())).await;
    let mut anna = Client::connect(&url, ANNA_TOKEN, Protocol::New).await;
    let (created, err, _) = anna
        .tool("add_matter", json!({"title":"Invented beacon"}))
        .await;
    assert!(!err, "{created}");
    let id = &created["changed"][0]["id"];
    let (matter, err, _) = anna.tool("read_matter", json!({"id":id})).await;
    assert!(!err, "{matter}");
    let command = json!({
        "id":id,"if_revision":matter["revision"],"state":"done","reminder_tap":"invented-tap"
    });
    let (closed, err, _) = anna.tool("change_matter", command.clone()).await;
    assert!(!err, "{closed}");
    assert_eq!(closed["changed"][0]["state"], "done");
    let (undo, err, _) = anna.tool("undo_last", json!({})).await;
    assert!(!err, "{undo}");
    let (replay, err, _) = anna.tool("change_matter", command).await;
    assert!(!err, "{replay}");
    assert_eq!(replay["changed"], json!([]));
    let (matter, err, _) = anna.tool("read_matter", json!({"id":id})).await;
    assert!(!err, "{matter}");
    assert_eq!(matter["state"], "open");
    stop.cancel();
    handle.await.unwrap();
}
