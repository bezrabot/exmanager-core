//! An invented client takes the same HTTP route as a connector.
use exmanager_core::people::PersonId;
use exmanager_mcp::{callers::OAuth, files::Files, server};
use reqwest::{Client, Response, StatusCode};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use url::Url;
#[path = "oauth/browser_session.rs"]
mod browser_session;
#[path = "oauth/friends.rs"]
mod friends;
#[path = "oauth/new_matter.rs"]
mod new_matter;

const CALLBACK: &str = "https://example.test/connector/callback";
const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
const CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";

async fn json_body(response: Response, status: StatusCode) -> Value {
    assert_eq!(response.status(), status);
    response.json().await.unwrap()
}

async fn mcp(http: &Client, url: &str, token: &str, method: &str, mut params: Value) -> Response {
    params["_meta"] = json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientInfo": {"name":"invented-client","version":"1"},
        "io.modelcontextprotocol/clientCapabilities": {}
    });
    let mut request = http
        .post(url)
        .bearer_auth(token)
        .header("Accept", "application/json, text/event-stream")
        .header("MCP-Protocol-Version", "2026-07-28")
        .header("Mcp-Method", method);
    if let Some(name) = params["name"].as_str() {
        request = request.header("Mcp-Name", name);
    }
    request
        .json(&json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}))
        .send()
        .await
        .unwrap()
}

#[tokio::test]
async fn connector_signs_in_refreshes_and_loses_access_on_revocation() {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    let dir = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    let person = PersonId("invented-account".into());
    let auth_dir = dir.path().join("auth");
    let data = dir.path().join("data");
    let files = Files::open(&data).unwrap();
    let vault = data.join("private").join(&person.0);
    let mut private_dir = std::fs::DirBuilder::new();
    private_dir.recursive(true).mode(0o700);
    private_dir.create(&auth_dir).unwrap();
    for folder in ["matters", "finds"] {
        private_dir.create(vault.join(folder)).unwrap();
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let issuer = format!("http://{}", listener.local_addr().unwrap());
    let oauth = OAuth::open(&auth_dir, &issuer, &[]).unwrap();
    let admin = |args: &[&str]| {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_exmanager-mcp"))
            .args(args)
            .args([
                "--auth-dir",
                auth_dir.to_str().unwrap(),
                "--issuer",
                &issuer,
            ])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "admin command failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    let stop = CancellationToken::new();
    let server = tokio::spawn(server::serve(listener, files, oauth.clone(), stop.clone()));
    let http = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let resource = format!("{issuer}/mcp");
    let denied = http.post(&resource).send().await.unwrap();
    assert_eq!(denied.status(), 401);
    let challenge = denied.headers()["www-authenticate"].to_str().unwrap();
    let metadata_url = challenge.split('"').nth(1).unwrap();
    assert_eq!(
        metadata_url,
        format!("{issuer}/.well-known/oauth-protected-resource/mcp")
    );
    let metadata = json_body(http.get(metadata_url).send().await.unwrap(), StatusCode::OK).await;
    assert_eq!(metadata["resource"], resource);
    assert_eq!(metadata["authorization_servers"], json!([issuer]));
    let metadata = json_body(
        http.get(format!("{issuer}/.well-known/oauth-authorization-server"))
            .send()
            .await
            .unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(
        metadata["code_challenge_methods_supported"],
        json!(["S256"])
    );
    let registration = metadata["registration_endpoint"].as_str().unwrap();
    let authorization = metadata["authorization_endpoint"].as_str().unwrap();
    let token = metadata["token_endpoint"].as_str().unwrap();
    let register =
        |uri: &str| {
            http.post(registration).json(&json!({
        "client_name": "Invented connector", "redirect_uris": [uri],
        "token_endpoint_auth_method": "none",
        "grant_types": ["authorization_code", "refresh_token"], "response_types": ["code"]
    })).send()
        };
    assert_eq!(
        register("https://example.test/cb#fragment")
            .await
            .unwrap()
            .status(),
        400
    );
    let client = json_body(register(CALLBACK).await.unwrap(), StatusCode::CREATED).await;
    let client = client["client_id"].as_str().unwrap();
    let invitation = admin(&["invite", &person.0]);
    let old = admin(&["invite", &person.0, "--ttl", "0"]);
    let invite = Url::parse(&invitation).unwrap();
    assert_eq!(invite.path(), "/signin");
    let page = http
        .get(&invitation)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(page.contains("lang=\"ru\"") && page.contains("lang=\"en\""));
    let stage = http
        .post(format!("{issuer}/signin"))
        .header("Origin", &issuer)
        .form(&[("invitation", invite.fragment().unwrap())])
        .send()
        .await
        .unwrap();
    assert_eq!(stage.status(), 200);
    let cookie = stage.headers()["set-cookie"]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    let params = |redirect| {
        [
            ("client_id", client),
            ("redirect_uri", redirect),
            ("code_challenge", CHALLENGE),
            ("code_challenge_method", "S256"),
            ("state", "invented-state"),
            ("resource", resource.as_str()),
            ("response_type", "code"),
        ]
    };
    let foreign = http
        .get(authorization)
        .query(&params("https://foreign.test/elsewhere"))
        .send()
        .await
        .unwrap();
    assert_eq!(foreign.status(), 400);
    assert!(!foreign.headers().contains_key("location"));
    let start = http
        .get(authorization)
        .query(&params(CALLBACK))
        .send()
        .await
        .unwrap();
    assert_eq!(start.status(), 200);
    let consent = |link: &str| {
        let mut fields = params(CALLBACK).to_vec();
        fields.push(("invitation", link));
        http.post(authorization)
            .header("Origin", &issuer)
            .form(&fields)
            .send()
    };
    assert_eq!(consent(&old).await.unwrap().status(), 400);
    let login = http
        .post(authorization)
        .header("Origin", &issuer)
        .header("Cookie", cookie)
        .form(&params(CALLBACK))
        .send()
        .await
        .unwrap();
    assert_eq!(login.status(), 302);
    let code = |redirect: Response| {
        assert_eq!(redirect.status(), 302);
        let target = Url::parse(redirect.headers()["location"].to_str().unwrap()).unwrap();
        assert_eq!(target.origin(), Url::parse(CALLBACK).unwrap().origin());
        let params: std::collections::HashMap<_, _> = target.query_pairs().into_owned().collect();
        assert_eq!(params["state"], "invented-state");
        assert_eq!(params["iss"], issuer);
        params["code"].clone()
    };
    browser_session::check_admin_consent(&http, &issuer, &login).await;
    let first = code(login);
    assert_eq!(consent(&invitation).await.unwrap().status(), 400);
    let exchange = |code: &str, verifier: &str, audience: &str| {
        http.post(token)
            .form(&[
                ("grant_type", "authorization_code"),
                ("code", code),
                ("client_id", client),
                ("redirect_uri", CALLBACK),
                ("code_verifier", verifier),
                ("resource", audience),
            ])
            .send()
    };
    assert_eq!(
        exchange(&first, &"x".repeat(43), &resource)
            .await
            .unwrap()
            .status(),
        400
    );
    assert_eq!(
        exchange(&first, VERIFIER, &resource)
            .await
            .unwrap()
            .status(),
        400
    );
    let second = code(consent(&admin(&["invite", &person.0])).await.unwrap());
    assert_eq!(
        exchange(&second, VERIFIER, "https://other.test/mcp")
            .await
            .unwrap()
            .status(),
        400
    );
    let tokens = json_body(
        exchange(&second, VERIFIER, &resource).await.unwrap(),
        StatusCode::OK,
    )
    .await;
    let access = tokens["access_token"].as_str().unwrap();
    let refresh_token = tokens["refresh_token"].as_str().unwrap();
    assert!(tokens["expires_in"].as_u64().unwrap() <= 600);
    let tools = json_body(
        mcp(&http, &resource, access, "tools/list", json!({})).await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(
        tools["result"]["tools"][0]["_meta"]["securitySchemes"][0]["type"],
        "oauth2"
    );
    let added = json_body(
        mcp(
            &http,
            &resource,
            access,
            "tools/call",
            json!({"name":"add_matter","arguments":{"title":"Make a paper model"}}),
        )
        .await,
        StatusCode::OK,
    )
    .await;
    assert_ne!(added["result"]["isError"].as_bool(), Some(true), "{added}");
    let matter: Value =
        serde_json::from_str(added["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(matter["changed"][0]["watcher"], "invented-account");

    // The browser uses its own one-time session, but changes the same private book.
    let other = PersonId("invented-other-account".into());
    let other_vault = data.join("private").join(&other.0);
    for folder in ["matters", "finds"] {
        private_dir.create(other_vault.join(folder)).unwrap();
    }
    let hidden = exmanager_mcp::book::add(
        &Default::default(),
        &other,
        "other-secret-case".into(),
        exmanager_mcp::book::NewMatter {
            title: "Hidden invented title".into(),
            ..Default::default()
        },
    )
    .unwrap();
    matters_in_files::Store::new(other_vault.join("matters"))
        .create(&matters_in_files::Document::new(
            hidden.matters[0].1.clone(),
        ))
        .unwrap();

    let page = format!("{issuer}/");
    let sign_in = |link: &str| {
        http.post(format!("{issuer}/page/sign-in"))
            .header("Origin", &issuer)
            .form(&[("invitation", link)])
            .send()
    };
    let browser_link = oauth.invite(&person, 3600).unwrap();
    let signed_in = sign_in(&browser_link).await.unwrap();
    assert_eq!(signed_in.status(), 303);
    let web_cookie = signed_in.headers()["set-cookie"]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    assert_eq!(sign_in(&browser_link).await.unwrap().status(), 400);
    let shown = http
        .get(&page)
        .header("Cookie", web_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(shown.status(), 200);
    // Browser form navigations with no-referrer send a null Origin.
    assert_eq!(shown.headers()["referrer-policy"], "same-origin");
    let html = shown.text().await.unwrap();
    assert!(html.contains("Make a paper model"));
    assert!(!html.contains("Hidden invented title"));
    assert!(!html.contains("other-secret-case"));
    const CHAT: &str = "conv_invented_new";
    const PRIVATE_CHAT: &str = "conv_invented_other";
    let chat_files = Files::open(&data).unwrap();
    let register_chat = |owner: &PersonId, id| {
        exmanager_mcp::messages::check(&chat_files, owner, id, "https://example.test/unread")
            .unwrap()
    };
    let other = PersonId("invented-other-account".into());
    for folder in ["matters", "finds"] {
        private_dir
            .create(data.join("private").join(&other.0).join(folder))
            .unwrap();
    }
    assert_eq!(
        register_chat(&person, CHAT),
        Some(exmanager_mcp::messages::Outcome::Undecided { ask: true })
    );
    assert_eq!(
        register_chat(&person, CHAT),
        Some(exmanager_mcp::messages::Outcome::Undecided { ask: false })
    );
    register_chat(&other, PRIVATE_CHAT);
    let home = || http.get(&page).header("Cookie", web_cookie).send();
    let question = "Разрешить чтение нового чата";
    let html_with_chat = home().await.unwrap().text().await.unwrap();
    assert_eq!(html_with_chat.matches(question).count(), 1);
    assert!(html_with_chat.contains(CHAT));
    assert!(html_with_chat.contains("Новые"));
    assert!(!html_with_chat.contains(PRIVATE_CHAT));
    assert!(!html_with_chat.contains("https://example.test/unread"));

    let chat_edit = |origin: &str, cookie: &str, action: &str, id: &str| {
        http.post(format!("{issuer}/page/chats"))
            .header("Origin", origin)
            .header("Cookie", cookie)
            .form(&[("id", id), ("action", action), ("category", "Учебные")])
            .send()
    };
    assert_eq!(
        chat_edit(&issuer, "", "yes", CHAT).await.unwrap().status(),
        401
    );
    assert_eq!(
        chat_edit("https://foreign.test", web_cookie, "yes", CHAT)
            .await
            .unwrap()
            .status(),
        403
    );
    assert_eq!(
        chat_edit(&issuer, web_cookie, "yes", PRIVATE_CHAT)
            .await
            .unwrap()
            .status(),
        409
    );
    assert_eq!(
        chat_edit(&issuer, web_cookie, "yes", CHAT)
            .await
            .unwrap()
            .status(),
        303
    );
    assert_eq!(
        chat_edit(&issuer, web_cookie, "yes", CHAT)
            .await
            .unwrap()
            .status(),
        303
    );
    assert_eq!(
        chat_edit(&issuer, web_cookie, "no", CHAT)
            .await
            .unwrap()
            .status(),
        409
    );
    assert_eq!(register_chat(&person, CHAT), None);
    assert!(
        !home()
            .await
            .unwrap()
            .text()
            .await
            .unwrap()
            .contains(question)
    );
    let chats = exmanager_mcp::messages::list(&chat_files, &person).unwrap();
    assert_eq!(chats.chats[0].category, "Учебные");
    assert_eq!(
        chat_edit(&issuer, web_cookie, "forget", CHAT)
            .await
            .unwrap()
            .status(),
        303
    );
    assert_eq!(
        exmanager_mcp::messages::list(&chat_files, &person)
            .unwrap()
            .reads(CHAT),
        None
    );
    assert_eq!(
        chat_edit(&issuer, web_cookie, "undo", "")
            .await
            .unwrap()
            .status(),
        303
    );
    assert_eq!(register_chat(&person, CHAT), None);
    assert_eq!(
        chat_edit(&issuer, web_cookie, "set_no", "conv_invented_manual")
            .await
            .unwrap()
            .status(),
        303
    );
    assert_eq!(
        exmanager_mcp::messages::list(&chat_files, &person)
            .unwrap()
            .reads("conv_invented_manual"),
        Some(false)
    );

    let id = matter["changed"][0]["id"].as_str().unwrap();
    let open_card = |id: &str| {
        http.get(&page)
            .query(&[("tab", "project"), ("matter", id)])
            .header("Cookie", web_cookie)
            .send()
    };
    let card = open_card(id).await.unwrap();
    assert_eq!(card.status(), 200);
    let card = card.text().await.unwrap();
    assert!(card.contains("<h1>Make a paper model</h1>"));
    assert!(card.contains("Внутри · 0 из 0"), "{card}");
    let hidden_card = open_card("other-secret-case").await.unwrap();
    let missing_card = open_card("missing-case").await.unwrap();
    assert_eq!(hidden_card.status(), 404);
    assert_eq!(hidden_card.status(), missing_card.status());
    assert_eq!(
        hidden_card.text().await.unwrap(),
        missing_card.text().await.unwrap()
    );
    new_matter::check(&http, &issuer, web_cookie, access, id).await;
    let revision = card
        .split_once("name=revision value=\"")
        .unwrap()
        .1
        .split('"')
        .next()
        .unwrap();
    let close = |origin: &str, id: &str| {
        http.post(format!("{issuer}/page/close"))
            .header("Origin", origin)
            .header("Cookie", web_cookie)
            .form(&[("id", id), ("revision", revision)])
            .send()
    };
    assert_eq!(
        close("https://foreign.test", id).await.unwrap().status(),
        403
    );
    assert_eq!(
        close(&issuer, "other-secret-case").await.unwrap().status(),
        404
    );
    assert_eq!(close(&issuer, id).await.unwrap().status(), 303);
    let read = json_body(
        mcp(
            &http,
            &resource,
            access,
            "tools/call",
            json!({"name":"read_matter","arguments":{"id":id}}),
        )
        .await,
        StatusCode::OK,
    )
    .await;
    let read: Value =
        serde_json::from_str(read["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(read["state"], "done");

    let prefs = http
        .post(format!("{issuer}/page/settings"))
        .header("Origin", &issuer)
        .header("Cookie", web_cookie)
        .form(&[
            ("offset_min", "180"),
            ("quiet_start", "23:00"),
            ("quiet_end", "08:30"),
            ("max_per_day", "3"),
        ])
        .send()
        .await
        .unwrap();
    assert_eq!(prefs.status(), 303);
    let preferences = |name| {
        mcp(
            &http,
            &resource,
            access,
            "tools/call",
            json!({"name":name,"arguments":{}}),
        )
    };
    let saved = json_body(preferences("reminder_settings").await, StatusCode::OK).await;
    let saved: Value =
        serde_json::from_str(saved["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(saved["offset_min"], 180);
    let undone = json_body(preferences("undo_last").await, StatusCode::OK).await;
    assert!(undone["result"]["content"].is_array(), "{undone}");
    assert_ne!(
        undone["result"]["isError"].as_bool(),
        Some(true),
        "{undone}"
    );
    let restored = json_body(preferences("reminder_settings").await, StatusCode::OK).await;
    let restored: Value =
        serde_json::from_str(restored["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(restored["offset_min"], 0);

    let refresh = |credential: &str| {
        http.post(token)
            .form(&[
                ("grant_type", "refresh_token"),
                ("client_id", client),
                ("refresh_token", credential),
                ("resource", resource.as_str()),
            ])
            .send()
    };
    let rotated = json_body(refresh(refresh_token).await.unwrap(), StatusCode::OK).await;
    assert_ne!(tokens["refresh_token"], rotated["refresh_token"]);
    let next_access = rotated["access_token"].as_str().unwrap();
    assert_eq!(
        mcp(&http, &resource, next_access, "tools/list", json!({}))
            .await
            .status(),
        200
    );
    // A repeat right after (a lost answer, a second window) still works.
    let repeated = json_body(refresh(refresh_token).await.unwrap(), StatusCode::OK).await;
    assert_eq!(
        mcp(
            &http,
            &resource,
            repeated["access_token"].as_str().unwrap(),
            "tools/list",
            json!({})
        )
        .await
        .status(),
        200
    );
    // The person invites one more app of their own, without the administrator.
    let invite_app = || async {
        let result = json_body(
            mcp(
                &http,
                &resource,
                repeated["access_token"].as_str().unwrap(),
                "tools/call",
                json!({"name":"invite_another_app","arguments":{}}),
            )
            .await,
            StatusCode::OK,
        )
        .await;
        let result: Value =
            serde_json::from_str(result["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        let link = result["link"].as_str().unwrap();
        assert!(link.starts_with(&format!("{issuer}/signin#")));
        link.to_owned()
    };
    let own = invite_app().await;
    assert_eq!(sign_in(&own).await.unwrap().status(), 400);
    let approved = consent(&own).await.unwrap();
    browser_session::check_app_consent(&approved);
    let own_code = code(approved);
    assert_eq!(
        exchange(&own_code, VERIFIER, &resource)
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(consent(&own).await.unwrap().status(), 400);
    let own = invite_app().await;

    let last = code(consent(&admin(&["invite", &person.0])).await.unwrap());
    let tokens = json_body(
        exchange(&last, VERIFIER, &resource).await.unwrap(),
        StatusCode::OK,
    )
    .await;
    let outstanding = code(consent(&admin(&["invite", &person.0])).await.unwrap());
    let pending = admin(&["invite", &person.0]);
    for secret in [
        invite.fragment().unwrap(),
        &first,
        tokens["access_token"].as_str().unwrap(),
        tokens["refresh_token"].as_str().unwrap(),
    ] {
        for entry in auth_dir.read_dir().unwrap() {
            let bytes = std::fs::read(entry.unwrap().path()).unwrap();
            assert!(!bytes.windows(secret.len()).any(|w| w == secret.as_bytes()));
        }
    }
    admin(&["revoke", &person.0]);
    assert_eq!(
        mcp(
            &http,
            &resource,
            tokens["access_token"].as_str().unwrap(),
            "tools/list",
            json!({})
        )
        .await
        .status(),
        401
    );
    assert_eq!(
        refresh(tokens["refresh_token"].as_str().unwrap())
            .await
            .unwrap()
            .status(),
        400
    );
    let after_revoke = http
        .get(page)
        .header("Cookie", web_cookie)
        .send()
        .await
        .unwrap();
    assert!(
        !after_revoke
            .text()
            .await
            .unwrap()
            .contains("Make a paper model")
    );
    assert_eq!(consent(&pending).await.unwrap().status(), 400);
    assert_eq!(consent(&own).await.unwrap().status(), 400);
    assert_eq!(
        exchange(&outstanding, VERIFIER, &resource)
            .await
            .unwrap()
            .status(),
        400
    );

    // A confidential connector still needs PKCE and an invitation, and it
    // must authenticate again to refresh the grant.
    for method in ["client_secret_basic", "client_secret_post"] {
        let client_record = json_body(
            http.post(registration)
                .json(&json!({
                    "redirect_uris": [CALLBACK], "token_endpoint_auth_method": method,
                }))
                .send()
                .await
                .unwrap(),
            StatusCode::CREATED,
        )
        .await;
        let client_id = client_record["client_id"].as_str().unwrap();
        let client_secret = client_record["client_secret"].as_str().unwrap();
        let link = admin(&["invite", &person.0]);
        let mut form = params(CALLBACK).to_vec();
        form[0].1 = client_id;
        form.push(("invitation", &link));
        let code = code(
            http.post(authorization)
                .header("Origin", &issuer)
                .form(&form)
                .send()
                .await
                .unwrap(),
        );
        let authenticate = |fields: &[(&str, &str)]| {
            let mut form: Vec<_> = fields
                .iter()
                .map(|(key, value)| (*key, (*value).to_owned()))
                .collect();
            if method == "client_secret_basic" {
                http.post(token)
                    .basic_auth(client_id, Some(client_secret))
                    .form(&form)
            } else {
                form.push(("client_id", client_id.to_owned()));
                form.push(("client_secret", client_secret.to_owned()));
                http.post(token).form(&form)
            }
        };
        let tokens = json_body(
            authenticate(&[
                ("grant_type", "authorization_code"),
                ("code", &code),
                ("redirect_uri", CALLBACK),
                ("code_verifier", VERIFIER),
            ])
            .send()
            .await
            .unwrap(),
            StatusCode::OK,
        )
        .await;
        let refresh = tokens["refresh_token"].as_str().unwrap();
        let form = [("grant_type", "refresh_token"), ("refresh_token", refresh)];
        assert_eq!(
            http.post(token)
                .form(&[form[0], form[1], ("client_id", client_id)])
                .send()
                .await
                .unwrap()
                .status(),
            400
        );
        json_body(authenticate(&form).send().await.unwrap(), StatusCode::OK).await;
    }

    // New unauthenticated clients cannot grow the store without a bound.
    for _ in 0..20 {
        assert_eq!(
            register(CALLBACK).await.unwrap().status(),
            StatusCode::CREATED
        );
    }
    let limited = register(CALLBACK).await.unwrap();
    assert_eq!(limited.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(limited.headers()["retry-after"], "60");

    // Age just the pending clients rather than sleeping for a real minute.
    rusqlite::Connection::open(auth_dir.join("oauth.sqlite3"))
        .unwrap()
        .execute(
            "UPDATE clients SET created = created - 60 WHERE granted = 0",
            [],
        )
        .unwrap();
    assert_eq!(
        register(CALLBACK).await.unwrap().status(),
        StatusCode::CREATED
    );

    stop.cancel();
    server.await.unwrap().unwrap();
}
