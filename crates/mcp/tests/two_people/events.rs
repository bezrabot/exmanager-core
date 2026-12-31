use super::*;

const EVENT: &str = "matter.changed";

#[tokio::test]
async fn subscriptions_receive_visible_matters_and_never_hidden_ones() {
    let (url, stop, _temp) = start().await;
    let mut anna = Client::connect(&url, ANNA_TOKEN, Protocol::New).await;
    let mut boris = Client::connect(&url, BORIS_TOKEN, Protocol::New).await;
    let (_, discover) = anna.post("server/discover", None, json!({})).await;
    assert!(
        discover["result"]["capabilities"]["extensions"]["io.modelcontextprotocol/events"]
            .is_object()
    );

    let boot = anna
        .post(
            "events/poll",
            Some(EVENT),
            json!({"name":EVENT,"cursor":null}),
        )
        .await
        .1;
    assert_eq!(boot["result"]["events"], json!([]));
    let cursor = boot["result"]["cursor"].as_str().unwrap();
    let (hidden, error, _) = boris
        .tool(
            "add_matter",
            json!({"title":"Invented hidden event","due":NOON}),
        )
        .await;
    assert!(!error);
    let (own, error, _) = anna
        .tool("add_matter", json!({"title":"Invented visible event"}))
        .await;
    assert!(!error);
    let own = own["changed"][0]["id"].as_str().unwrap();
    let first = anna
        .post(
            "events/poll",
            Some(EVENT),
            json!({"name":EVENT,"cursor":cursor}),
        )
        .await
        .1;
    assert_eq!(first["result"]["events"].as_array().unwrap().len(), 1);
    assert_eq!(
        first["result"]["events"][0]["data"],
        json!({"id":own,"reason":"new_matter"})
    );
    assert!(
        !first
            .to_string()
            .contains(hidden["changed"][0]["id"].as_str().unwrap())
    );
    let (_, error, _) = anna
        .tool("change_matter", json!({"id":own,"due":NOON}))
        .await;
    assert!(!error);
    let due = anna
        .post(
            "events/poll",
            Some(EVENT),
            json!({"name":EVENT,"cursor":first["result"]["cursor"]}),
        )
        .await
        .1;
    assert_eq!(due["result"]["events"].as_array().unwrap().len(), 1);
    assert_eq!(
        due["result"]["events"][0]["data"],
        json!({"id":own,"reason":"due_today"})
    );
    for args in [
        json!({"action":"claim","agent":"invented-agent"}),
        json!({"action":"said","agent":"invented-agent","to":"boris","text":"Invented letter"}),
        json!({"action":"answered","to":"boris","text":"Invented answer"}),
    ] {
        let mut args = args;
        args["id"] = json!(own);
        args["reason"] = json!("invented-occasion");
        let (result, error, _) = anna.tool("occasion", args).await;
        assert!(!error, "{result}");
    }
    let answered = anna
        .post(
            "events/poll",
            Some(EVENT),
            json!({"name":EVENT,"cursor":due["result"]["cursor"]}),
        )
        .await
        .1;
    assert_eq!(
        answered["result"]["events"][0]["data"],
        json!({"id":own,"reason":"answered"})
    );
    assert!(!answered.to_string().contains("Invented answer"));
    stop.cancel();
}

fn modern(mut params: Value) -> Value {
    params["_meta"] = json!({
        "io.modelcontextprotocol/protocolVersion":"2026-07-28",
        "io.modelcontextprotocol/clientInfo":{"name":"invented","version":"1"},
        "io.modelcontextprotocol/clientCapabilities":{
            "extensions":{"io.modelcontextprotocol/tasks":{}},
            "elicitation":{"form":{}}
        }
    });
    params
}

#[tokio::test]
async fn tasks_and_questions_stay_with_the_calling_person() {
    let (url, stop, _temp) = start().await;
    let mut anna = Client::connect(&url, ANNA_TOKEN, Protocol::New).await;
    let mut boris = Client::connect(&url, BORIS_TOKEN, Protocol::New).await;
    let (_, start) = anna
        .post(
            "tools/call",
            Some("search"),
            modern(json!({"name":"search","arguments":{"text":"gift"}})),
        )
        .await;
    assert_eq!(start["result"]["resultType"], "task");
    let id = start["result"]["taskId"]
        .as_str()
        .unwrap_or_else(|| panic!("missing top-level taskId: {start}"));
    let get = modern(json!({"taskId":id}));
    let (_, hidden) = boris.post("tasks/get", Some(id), get.clone()).await;
    assert_eq!(hidden["error"]["code"], -32602);
    let result = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let (_, response) = anna.post("tasks/get", Some(id), get.clone()).await;
            if response["result"]["status"] != "working" {
                break response;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(result["result"]["status"], "completed", "{result}");
    let content = result["result"]["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("missing tool result: {result}"));
    let body: Value = serde_json::from_str(content).unwrap();
    assert!(body.to_string().contains("anna-secret-top"));
    assert_eq!(body["meaning_search"], "disabled", "{body}");

    let ask = json!({"name":"finds","arguments":{"answer":"anna-secret-find"}});
    let (_, question) = anna
        .post("tools/call", Some("finds"), modern(ask.clone()))
        .await;
    assert_eq!(
        question["result"]["resultType"], "input_required",
        "{question}"
    );
    let mut retry = ask;
    retry["requestState"] = question["result"]["requestState"].clone();
    retry["inputResponses"] = json!({"decision":{"action":"accept","content":{"yes":true}}});
    let (_, refused) = boris
        .post("tools/call", Some("finds"), modern(retry.clone()))
        .await;
    assert!(refused["error"].is_object());
    let (_, answered) = anna.post("tools/call", Some("finds"), modern(retry)).await;
    assert_eq!(answered["result"]["resultType"], "complete", "{answered}");
    assert!(
        answered.to_string().contains("call the plumber"),
        "{answered}"
    );
    stop.cancel();
}

#[tokio::test]
async fn the_post_stream_delivers_an_id_and_reason_without_matter_text() {
    let (url, stop, _temp) = start().await;
    let mut anna = Client::connect(&url, ANNA_TOKEN, Protocol::New).await;
    let mut boris = Client::connect(&url, BORIS_TOKEN, Protocol::New).await;
    let mut stream = anna
        .http
        .post(&url)
        .header("Accept", "application/json, text/event-stream")
        .header("MCP-Protocol-Version", "2026-07-28")
        .header("Mcp-Method", "events/stream")
        .header("Mcp-Name", EVENT)
        .bearer_auth(ANNA_TOKEN)
        .json(
            &json!({"jsonrpc":"2.0","id":"stream-fixture","method":"events/stream",
            "params": modern(json!({"name":EVENT,"cursor":null,"heartbeatMs":1000}))}),
        )
        .timeout(std::time::Duration::from_secs(8))
        .send()
        .await
        .unwrap();
    assert_eq!(stream.status(), 200);
    assert!(
        stream.headers()["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/event-stream")
    );
    let first = stream.chunk().await.unwrap().unwrap();
    let first = parse_body(std::str::from_utf8(&first).unwrap());
    assert_eq!(first["method"], "notifications/events/active");
    assert_eq!(
        first["params"]["_meta"]["io.modelcontextprotocol/subscriptionId"],
        "stream-fixture"
    );
    let (hidden, error, _) = boris
        .tool("add_matter", json!({"title":"Invented private title"}))
        .await;
    assert!(!error);
    let (visible, error, _) = anna
        .tool("add_matter", json!({"title":"Invented stream title"}))
        .await;
    assert!(!error);
    let hidden = hidden["changed"][0]["id"].as_str().unwrap();
    let visible = &visible["changed"][0]["id"];
    let mut data = String::new();
    while let Some(chunk) = stream.chunk().await.unwrap() {
        data.push_str(std::str::from_utf8(&chunk).unwrap());
        if data.contains("notifications/events/event") && data.ends_with("\n\n") {
            break;
        }
    }
    assert!(data.contains("notifications/events/event"), "{data}");
    assert!(!data.contains(hidden));
    assert!(!data.contains("Invented stream title"));
    assert!(
        data.lines()
            .filter_map(|line| line.strip_prefix("data:"))
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .any(|v| v["params"]["data"] == json!({"id":visible,"reason":"new_matter"}))
    );
    stop.cancel();
}
