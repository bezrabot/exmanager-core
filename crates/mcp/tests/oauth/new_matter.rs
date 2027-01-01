use super::*;

pub(super) async fn check(http: &Client, issuer: &str, cookie: &str, access: &str, parent: &str) {
    let get = |path: &str| http.get(format!("{issuer}{path}")).header("Cookie", cookie);
    let post = |path: &str| format!("{issuer}{path}");
    let create = |form: &[(&str, &str)]| {
        http.post(post("/page/new?tab=project"))
            .header("Cookie", cookie)
            .header("Origin", issuer)
            .form(form)
            .send()
    };
    for (origin, session, status) in [(issuer, "", 401), ("https://foreign.test", cookie, 403)] {
        let response = http
            .post(post("/page/new"))
            .header("Cookie", session)
            .header("Origin", origin)
            .form(&[("title", "Not saved")])
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), status);
    }
    for tab in ["today", "project", "waiting", "settings"] {
        let home = get(&format!("/?tab={tab}")).send().await.unwrap();
        assert!(
            home.text()
                .await
                .unwrap()
                .contains(&format!("/page/new?tab={tab}"))
        );
    }

    let plain = get("/page/new").send().await.unwrap();
    assert_eq!(plain.status(), 200);
    let html = plain.text().await.unwrap();
    assert_eq!(html.matches(" required").count(), 1);
    assert!(html.contains("name=due type=date"));
    assert!(!html.contains("<script"));
    for secret in [
        "Hidden invented title",
        "other-secret-case",
        "invented-other-account",
    ] {
        assert!(!html.contains(secret));
    }

    let card = get(&format!("/?tab=project&matter={parent}"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    for field in ["within", "waits_for"] {
        assert!(card.contains(&format!("/page/new?tab=project&amp;{field}={parent}")));
        let form = get(&format!("/page/new?tab=project&{field}={parent}"))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        let select = form
            .split_once(&format!("<select name={field}>"))
            .unwrap()
            .1;
        assert!(
            select
                .split_once("</select>")
                .unwrap()
                .0
                .contains(&format!("value=\"{parent}\" selected"))
        );
        let hidden = get(&format!("/page/new?{field}=other-secret-case"))
            .send()
            .await
            .unwrap();
        let missing = get(&format!("/page/new?{field}=missing-case"))
            .send()
            .await
            .unwrap();
        assert_eq!(hidden.status(), 404);
        assert_eq!(hidden.status(), missing.status());
        assert_eq!(hidden.text().await.unwrap(), missing.text().await.unwrap());
        let hidden = create(&[("title", "Not saved"), (field, "other-secret-case")])
            .await
            .unwrap();
        let missing = create(&[("title", "Not saved"), (field, "missing-case")])
            .await
            .unwrap();
        assert_eq!(hidden.status(), 404);
        assert_eq!(hidden.status(), missing.status());
        assert_eq!(hidden.text().await.unwrap(), missing.text().await.unwrap());
    }

    let list = |all_states: bool| async move {
        let rpc = mcp(
            http,
            &format!("{issuer}/mcp"),
            access,
            "tools/call",
            json!({"name":"list_matters","arguments":{"all_states": all_states}}),
        )
        .await;
        let result = json_body(rpc, StatusCode::OK).await;
        serde_json::from_str::<Value>(result["result"]["content"][0]["text"].as_str().unwrap())
            .unwrap()
    };
    let baseline = list(false).await;
    for form in [
        vec![("title", "Fold a test lantern")],
        vec![
            ("title", "Fold a test lantern"),
            ("within", parent),
            ("waits_for", parent),
            ("due", "2027-01-03"),
        ],
    ] {
        let created = create(&form).await.unwrap();
        assert_eq!(created.status(), 303);
        let location = created.headers()["location"].to_str().unwrap();
        let shown = get(location).send().await.unwrap().text().await.unwrap();
        assert!(shown.contains("Дело создано.") && shown.contains("/page/undo"));
        assert!(shown.contains("<h1>Fold a test lantern</h1>"));
        let listing = list(false).await;
        let matter = listing["matters"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["title"] == "Fold a test lantern")
            .unwrap();
        assert_eq!(matter["shared_with"], json!([]));
        assert_eq!(matter["watcher"], "invented-account");
        assert_eq!(matter["doer"], "person:invented-account");
        assert_eq!(matter["needed_by"], "person:invented-account");
        if form.len() > 1 {
            assert_eq!(matter["path"][0]["id"], parent);
            assert_eq!(matter["due"], 1_799_020_799_999_i64);
            assert_eq!(
                matter["waits_for"],
                json!([format!("matter:{parent}:Make a paper model")])
            );
        } else {
            assert_eq!(matter["path"], json!([]));
            assert!(matter["due"].is_null());
        }
        let undo = if form.len() == 1 {
            http.post(post("/page/undo"))
                .header("Origin", issuer)
                .header("Cookie", cookie)
                .send()
                .await
                .unwrap()
        } else {
            mcp(
                http,
                &format!("{issuer}/mcp"),
                access,
                "tools/call",
                json!({"name":"undo_last","arguments":{}}),
            )
            .await
        };
        assert_eq!(undo.status(), if form.len() == 1 { 303 } else { 200 });
        assert_eq!(list(false).await, baseline);
        let all = list(true).await;
        assert!(
            all["matters"]
                .as_array()
                .unwrap()
                .iter()
                .any(|entry| entry["id"] == matter["id"] && entry["state"] == "dropped")
        );
    }
}
