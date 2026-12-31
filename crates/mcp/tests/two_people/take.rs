//! A viewer takes a shared matter over HTTP, a second take fails naming the
//! holder, and release and a restart keep the files right.

use super::*;

async fn held(c: &mut Client, filter: &str) -> BTreeSet<String> {
    let (list, err, _) = c.tool("list_matters", json!({"held": filter})).await;
    assert!(!err, "{list}");
    ids(&list)
}

#[tokio::test]
async fn a_viewer_takes_and_releases_a_shared_matter_and_a_restart_keeps_it() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let (url, stop, handle) = start_files(seed(root)).await;
    let mut anna = Client::connect(&url, ANNA_TOKEN, Protocol::New).await;
    let mut boris = Client::connect(&url, BORIS_TOKEN, Protocol::New).await;

    // Boris takes the shared matter that Anna needs herself.
    let (taken, err, _) = boris
        .tool("take_matter", json!({"id": "shared-office"}))
        .await;
    assert!(!err, "{taken}");
    assert_eq!(taken["changed"][0]["doer"], "person:boris");

    // Anna sees who holds it, and her own take fails naming the holder.
    let (read, err, _) = anna
        .tool("read_matter", json!({"id": "shared-office"}))
        .await;
    assert!(!err, "{read}");
    assert_eq!(read["doer"], "person:boris");
    let (lost, err, _) = anna
        .tool("take_matter", json!({"id": "shared-office"}))
        .await;
    assert!(err);
    assert_eq!(lost, "boris holds this matter");
    assert!(!held(&mut anna, "free").await.contains("shared-office"));
    assert!(held(&mut boris, "mine").await.contains("shared-office"));

    // A repeated take is a safe no-op, and undo gives the work back.
    let (again, err, _) = boris
        .tool("take_matter", json!({"id": "shared-office"}))
        .await;
    assert!(!err, "{again}");
    assert_eq!(again["changed"], json!([]));
    let (undone, err, _) = boris.tool("undo_last", json!({})).await;
    assert!(!err, "{undone}");
    assert_eq!(undone["undone"][0]["doer"], "person:anna");

    // Only the watcher hands it on, and only to a person who sees it.
    let (handed, err, _) = anna
        .tool(
            "take_matter",
            json!({"id": "shared-office", "hand_to": "boris"}),
        )
        .await;
    assert!(!err, "{handed}");
    assert_eq!(handed["changed"][0]["doer"], "person:boris");
    let (stranger, err, _) = anna
        .tool(
            "take_matter",
            json!({"id": "shared-office", "hand_to": "clara"}),
        )
        .await;
    assert!(err);
    assert_eq!(stranger, "clara does not see this matter; share it first?");
    let (_, err, _) = boris
        .tool(
            "take_matter",
            json!({"id": "shared-office", "hand_to": "anna"}),
        )
        .await;
    assert!(err);
    stop.cancel();
    handle.await.unwrap();

    // After a restart the files still say Boris holds the work.
    let (url, stop, handle) = start_files(Files::open(root).unwrap()).await;
    let mut boris = Client::connect(&url, BORIS_TOKEN, Protocol::New).await;
    let (read, err, _) = boris
        .tool("read_matter", json!({"id": "shared-office"}))
        .await;
    assert!(!err, "{read}");
    assert_eq!(read["doer"], "person:boris");

    // Release gives the work back to whoever needs it, over a restart too.
    let (released, err, _) = boris
        .tool(
            "take_matter",
            json!({"id": "shared-office", "release": true}),
        )
        .await;
    assert!(!err, "{released}");
    assert_eq!(released["changed"][0]["doer"], "person:anna");
    stop.cancel();
    handle.await.unwrap();
    let (url, stop, _handle) = start_files(Files::open(root).unwrap()).await;
    let mut anna = Client::connect(&url, ANNA_TOKEN, Protocol::New).await;
    let mut boris = Client::connect(&url, BORIS_TOKEN, Protocol::New).await;
    let (read, err, _) = anna
        .tool("read_matter", json!({"id": "shared-office"}))
        .await;
    assert!(!err, "{read}");
    assert_eq!(read["doer"], "person:anna");
    assert!(held(&mut anna, "free").await.contains("shared-office"));
    assert!(!held(&mut boris, "mine").await.contains("shared-office"));
    stop.cancel();
}
