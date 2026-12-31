use super::*;

#[tokio::test]
async fn waits_block_start_and_show_a_circle_over_mcp() {
    let (url, stop, _temp) = start().await;
    let mut c = Client::connect(&url, ANNA_TOKEN, Protocol::New).await;
    let (before, error, _) = c.tool("add_matter", json!({"title": "Cut the card"})).await;
    assert!(!error, "{before}");
    let before = before["changed"][0]["id"].as_str().unwrap();
    let (after, error, _) = c
        .tool(
            "add_matter",
            json!({"title": "Fold the card", "within": before,
        "waits_for": [{"kind":"matter","value":before}]}),
        )
        .await;
    assert!(!error, "{after}");
    let after = after["changed"][0]["id"].as_str().unwrap();
    let (blocked, error, _) = c.tool("read_matter", json!({"id":after})).await;
    assert!(!error, "{blocked}");
    assert_eq!(blocked["startable"], false);
    assert_eq!(
        blocked["path"],
        json!([{"id": before, "title": "Cut the card"}])
    );
    assert_eq!(
        blocked["waits_for"],
        json!([format!("matter:{before}:Cut the card")])
    );

    let (list, error, _) = c.tool("list_matters", json!({})).await;
    assert!(!error, "{list}");
    let matters = list["matters"].as_array().unwrap();
    let startable = |id: &str| matters.iter().find(|m| m["id"] == id).unwrap()["startable"].clone();
    assert_eq!(startable(before), true);
    assert_eq!(startable(after), false);
    let (children, error, _) = c.tool("list_matters", json!({"within":before})).await;
    assert!(!error, "{children}");
    assert_eq!(children["count"], 1);
    assert_eq!(children["matters"][0]["id"], after);
    assert_eq!(children["matters"][0]["startable"], false);

    let (cycle, error, _) = c
        .tool(
            "change_matter",
            json!({"id":before,
        "waits_for":[{"kind":"matter","value":after}]}),
        )
        .await;
    assert!(!error, "{cycle}");
    let warning = cycle["warnings"][0].as_str().unwrap();
    assert!(warning.contains("Which link should be removed?"), "{cycle}");
    assert!(
        warning.contains(before) && warning.contains(after),
        "{cycle}"
    );

    let (cleared, error, _) = c
        .tool("change_matter", json!({"id":before,"waits_for":[]}))
        .await;
    assert!(!error, "{cleared}");
    assert_eq!(cleared["changed"][0]["startable"], true);
    assert_eq!(cleared["warnings"], json!([]));
    let (undone, error, _) = c.tool("undo_last", json!({})).await;
    assert!(!error, "{undone}");
    assert_eq!(undone["undone"][0]["startable"], false);
    assert_eq!(
        undone["undone"][0]["waits_for"],
        json!([format!("matter:{after}:Fold the card")])
    );
    let (closed, error, _) = c
        .tool(
            "change_matter",
            json!({"id":before,"state":"done","waits_for":[]}),
        )
        .await;
    assert!(!error, "{closed}");
    let (list, error, _) = c.tool("list_matters", json!({"all_states":true})).await;
    assert!(!error, "{list}");
    let matters = list["matters"].as_array().unwrap();
    let startable = |id: &str| matters.iter().find(|m| m["id"] == id).unwrap()["startable"].clone();
    assert_eq!(startable(before), false);
    assert_eq!(startable(after), true);
    stop.cancel();
}
