use super::*;

#[tokio::test]
async fn friend_registration_requires_approval_and_the_original_browser() {
    use std::{fs, os::unix::fs::PermissionsExt};

    let dir = tempfile::tempdir().unwrap();
    let auth = dir.path().join("auth");
    fs::create_dir(&auth).unwrap();
    fs::set_permissions(&auth, fs::Permissions::from_mode(0o700)).unwrap();
    let data = dir.path().join("data");
    let files = Files::open(&data).unwrap();
    let helper = dir.path().join("provision");
    fs::write(&helper, format!(
        "#!/bin/sh\nset -eu\nread -r key\n[ \"$key\" = 'invented-vault-key-123456789' ]\nmkdir -p '{0}/private/'\"$2\"/matters '{0}/private/'\"$2\"/finds\n",
        data.display()
    )).unwrap();
    fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let issuer = format!("http://{}", listener.local_addr().unwrap());
    let oauth = OAuth::open(&auth, &issuer, &[])
        .unwrap()
        .with_friend_registration(helper, vec!["invented-inviter".into()])
        .unwrap();
    let login = |person: &str| oauth.invite(&PersonId(person.into()), 600).unwrap();
    let inviter = login("invented-inviter");
    let member = login("invented-member");
    let stop = CancellationToken::new();
    let server = tokio::spawn(server::serve(listener, files, oauth.clone(), stop.clone()));
    let http = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let register = || {
        http.post(format!("{issuer}/register"))
            .json(&json!({
                "client_name": "Invented connector", "redirect_uris": [CALLBACK],
                "token_endpoint_auth_method": "none"
            }))
            .send()
    };
    let client = json_body(register().await.unwrap(), StatusCode::CREATED).await;
    let client = client["client_id"].as_str().unwrap();
    let auth_url = format!("{issuer}/authorize");
    let params = [
        ("client_id", client),
        ("redirect_uri", CALLBACK),
        ("code_challenge", CHALLENGE),
        ("code_challenge_method", "S256"),
        ("response_type", "code"),
        ("scope", "mcp"),
        ("state", "first"),
    ];
    let cookie = |response: &Response| {
        response.headers()["set-cookie"]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned()
    };
    let submit = |action, session: &str, state| {
        let mut fields = params.to_vec();
        fields[6].1 = state;
        fields.push(("space", action));
        http.post(&auth_url)
            .header("Origin", &issuer)
            .header("Cookie", session)
            .form(&fields)
            .send()
    };
    assert!(
        http.get(&auth_url)
            .query(&params)
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap()
            .contains("Создать своё пространство")
    );
    let start = submit("start", "", "first").await.unwrap();
    assert_eq!(start.status(), 200);
    let browser = cookie(&start);
    let html = start.text().await.unwrap();
    let code = html
        .split_once("<code>")
        .unwrap()
        .1
        .split_once("</code>")
        .unwrap()
        .0;
    let finish = |session: &str, state| submit("finish", session, state);
    assert_eq!(finish(&browser, "first").await.unwrap().status(), 409);
    assert!(!data.join("private").join(format!("friend-{code}")).exists());

    let login_web = |invitation: &str| {
        http.post(format!("{issuer}/page/sign-in"))
            .header("Origin", &issuer)
            .form(&[("invitation", invitation)])
            .send()
    };
    let approve = |session: &str, key: &str| {
        http.post(format!("{issuer}/friend/approve"))
            .header("Origin", &issuer)
            .header("Cookie", session)
            .form(&[("code", code), ("key", key)])
            .send()
    };
    let key = "invented-vault-key-123456789";
    assert_eq!(approve("", key).await.unwrap().status(), 403);
    assert_eq!(
        approve(&cookie(&login_web(&member).await.unwrap()), key)
            .await
            .unwrap()
            .status(),
        403
    );
    let inviter = cookie(&login_web(&inviter).await.unwrap());
    assert_eq!(
        approve(&inviter, "invented-wrong-key-123456789")
            .await
            .unwrap()
            .status(),
        503
    );
    assert_eq!(finish(&browser, "first").await.unwrap().status(), 409);
    assert_eq!(approve(&inviter, key).await.unwrap().status(), 200);
    assert_eq!(approve(&inviter, key).await.unwrap().status(), 200);
    assert_eq!(finish("", "first").await.unwrap().status(), 409);
    assert_eq!(finish(&browser, "changed").await.unwrap().status(), 409);
    let finished = finish(&browser, "first").await.unwrap();
    assert_eq!(finished.status(), 303);
    let web = cookie(&finished);
    let consent = http
        .get(format!(
            "{issuer}{}",
            finished.headers()["location"].to_str().unwrap()
        ))
        .header("Cookie", &web)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(consent.contains("Разрешить доступ приложению"));
    assert_eq!(finish(&browser, "first").await.unwrap().status(), 409);

    let person = format!("friend-{code}");
    let mut consent_fields = params.to_vec();
    consent_fields.push(("use_session", &person));
    let grant = http
        .post(&auth_url)
        .header("Origin", &issuer)
        .header("Cookie", &web)
        .form(&consent_fields)
        .send()
        .await
        .unwrap();
    let redirect = Url::parse(grant.headers()["location"].to_str().unwrap()).unwrap();
    let code = redirect.query_pairs().find(|(k, _)| k == "code").unwrap().1;
    let token = json_body(
        http.post(format!("{issuer}/token"))
            .form(&[
                ("grant_type", "authorization_code"),
                ("client_id", client),
                ("code", code.as_ref()),
                ("redirect_uri", CALLBACK),
                ("code_verifier", VERIFIER),
            ])
            .send()
            .await
            .unwrap(),
        StatusCode::OK,
    )
    .await;
    let list = mcp(
        &http,
        &format!("{issuer}/mcp"),
        token["access_token"].as_str().unwrap(),
        "tools/call",
        json!({"name":"list_matters","arguments":{}}),
    )
    .await;
    assert_eq!(list.status(), 200);
    let list = list.text().await.unwrap();
    assert!(
        list.contains(r#""matters":[]"#) || list.contains(r#"\"matters\":[]"#),
        "{list}"
    );

    for _ in 0..4 {
        assert_eq!(submit("start", "", "first").await.unwrap().status(), 200);
    }
    assert_eq!(submit("start", "", "first").await.unwrap().status(), 429);
    for _ in 0..20 {
        assert_eq!(register().await.unwrap().status(), 201);
    }
    assert_eq!(register().await.unwrap().status(), 429);
    stop.cancel();
    server.await.unwrap().unwrap();
}
