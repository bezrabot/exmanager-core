use super::*;
use std::os::unix::fs::PermissionsExt;
use std::sync::Mutex;

#[tokio::test]
async fn agent_handoff_closes_with_proof_and_can_be_undone() {
    let (url, stop, temp) = start().await;
    let item = Arc::new(Mutex::new(Value::Null));
    let remote = item.clone();
    let fixture = axum::Router::new().route(
        "/mcp",
        axum::routing::post(move |headers: axum::http::HeaderMap, axum::Json(rpc): axum::Json<Value>| {
            let item = remote.clone();
            async move {
                assert_eq!(headers["authorization"], "Bearer invented-herder-token");
                assert_eq!(headers["mcp-protocol-version"], "2026-07-28");
                assert_eq!(headers["mcp-method"], "tools/call");
                let params = &rpc["params"];
                let args = &params["arguments"];
                assert_eq!(args["topic"], "fixture");
                let mut item = item.lock().unwrap();
                let result = if params["name"] == "goal_list" {
                    if args["id"] != item["id"] || item.is_null() {
                        return axum::Json(json!({"jsonrpc":"2.0","id":rpc["id"],"result":{
                            "isError":true,"structuredContent":{"code":"task_not_found"}
                        }}));
                    }
                    json!({"item": *item})
                } else {
                    assert_eq!(params["name"], "goal_set");
                    assert_eq!(args["me"], "fixture-member");
                    assert!(item.is_null(), "must not file the item twice");
                    assert_eq!(args["text"], "Check the sample");
                    assert_eq!(args["check"], "Show the count");
                    assert_eq!(args["state"], "open");
                    *item = json!({"topic":"fixture","id":args["id"],"state":"open"});
                    // The write took effect but the reply did not confirm it.
                        return axum::Json(json!({"jsonrpc":"2.0","id":rpc["id"],"result":{
                            "isError":true,"structuredContent":{"code":"coordination_unavailable","effect":"unknown"}
                        }}));
                };
                axum::Json(json!({"jsonrpc":"2.0","id":rpc["id"],"result":{"structuredContent":result}}))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let herder = tokio::spawn(async move { axum::serve(listener, fixture).await.unwrap() });
    let config = temp.path().join("private/anna/herder.json");
    std::fs::write(
        &config,
        json!({
            "url": format!("http://{address}/mcp"),
            "token":"invented-herder-token",
            "topic":"fixture",
            "member":"fixture-member"
        })
        .to_string(),
    )
    .unwrap();
    std::fs::set_permissions(config, std::fs::Permissions::from_mode(0o600)).unwrap();

    let mut watcher = Client::connect(&url, ANNA_TOKEN, Protocol::New).await;
    let mut other = Client::connect(&url, BORIS_TOKEN, Protocol::New).await;
    let args = json!({"id":"anna-secret-budget","action":"hand","text":"Check the sample","check":"Show the count"});
    assert!(other.tool("agent_work", args.clone()).await.1);
    assert!(item.lock().unwrap().is_null());
    let (handed, error, _) = watcher.tool("agent_work", args.clone()).await;
    assert!(!error, "{handed}");
    let link = &handed["herder"];
    assert_eq!(link["state"], "open");
    assert_eq!(link["item"], item.lock().unwrap()["id"]);
    assert_eq!(
        link["link"],
        format!("http://{address}/unfinished?plan=fixture")
    );
    assert!(!watcher.tool("agent_work", args).await.1);
    let read = json!({"id":"anna-secret-budget"});
    assert_eq!(
        watcher.tool("read_matter", read.clone()).await.0["herder"],
        *link
    );
    {
        let mut item = item.lock().unwrap();
        item["state"] = json!("done");
        item["note"] = json!("Counted three samples");
    }
    let (done, error, _) = watcher
        .tool("agent_work", json!({"id":read["id"],"action":"sync"}))
        .await;
    assert!(!error, "{done}");
    assert_eq!(done["state"], "done");
    assert_eq!(done["herder"]["proof"], "Counted three samples");
    assert_eq!(
        watcher.tool("read_matter", read.clone()).await.0["state"],
        "done"
    );
    assert!(!watcher.tool("undo_last", json!({})).await.1);
    let undone = watcher.tool("read_matter", read).await.0;
    assert_eq!(undone["state"], "open");
    assert_eq!(undone["herder"]["state"], "open");
    stop.cancel();
    herder.abort();
}
