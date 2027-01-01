//! One invented firm at the HTTP boundary.
use exmanager_core::matters::{Matter, MatterId, Party, State, Wait};
use exmanager_core::people::{Address, Group, GroupId, Membership, Person, PersonId, Role};
use exmanager_mcp::{callers::OAuth, files::Files, server};
use matters_in_files::{Document, Record, record_to_text};
use reqwest::{Client, Response, StatusCode};
use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::path::Path;
use tokio_util::sync::CancellationToken;

fn id(i: usize) -> PersonId {
    PersonId(format!("staff-{i:02}"))
}

fn group(s: &str) -> GroupId {
    GroupId(s.into())
}

fn write<T: Record>(root: &Path, folder: &str, record: T) {
    fs::write(
        root.join(folder).join(format!("{}.md", record.id())),
        record_to_text(&Document::new(record)).unwrap(),
    )
    .unwrap();
}

fn fixture(root: &Path) -> Files {
    let files = Files::open(root).unwrap();
    for (name, within) in [
        ("Firm", None),
        ("East", Some("Firm")),
        ("West", Some("Firm")),
    ] {
        write(
            root,
            "directory/groups",
            Group {
                id: group(name),
                name: format!("Invented {name}"),
                within: within.map(group),
            },
        );
    }
    let mut members = Vec::new();
    for i in 0..20 {
        let person = id(i);
        for leaf in ["matters", "finds"] {
            fs::create_dir_all(root.join("private").join(&person.0).join(leaf)).unwrap();
        }
        write(
            root,
            "directory/people",
            Person {
                id: person.clone(),
                name: format!("Fixture Staff {i:02}"),
                addresses: vec![Address {
                    channel: "mail".into(),
                    value: "private@example.test".into(),
                }],
            },
        );
        members.push(Membership {
            person,
            group: group(if i == 0 {
                "Firm"
            } else if i <= 10 {
                "East"
            } else {
                "West"
            }),
            role: if i == 0 {
                Role::Admin
            } else if i == 1 {
                Role::Manager
            } else {
                Role::Member
            },
            since: 0,
            until: None,
        });
    }
    fs::write(
        root.join("directory/memberships.json"),
        serde_json::to_vec(&members).unwrap(),
    )
    .unwrap();
    // Include occupied records to check that mistaken onboarding approval
    // does not expose either personal or restricted shared work.
    fs::write(
        root.join("directory/web-onboarding.json"),
        r#"["staff-04","staff-17","staff-18","staff-19"]"#,
    )
    .unwrap();
    for i in 0..30 {
        let (watcher, doer) = if i < 10 {
            (id(3 + i), Party::Person(id(2)))
        } else if i == 15 {
            (id(3), Party::Group(group("East")))
        } else if i < 20 {
            (id(3), Party::Person(id(if i == 10 { 2 } else { 3 })))
        } else {
            (id(11), Party::Person(id(11)))
        };
        let mut viewers = Vec::new();
        if (10..15).contains(&i) || (20..25).contains(&i) {
            viewers.push(id(0));
        }
        if (10..=20).contains(&i) && i != 19 {
            viewers.push(id(1));
        }
        if i >= 19 {
            viewers.push(id(12));
        }
        if i == 25 {
            viewers.push(id(17));
        }
        if i == 10 || i == 11 {
            viewers.push(id(2));
        }
        let folder = if viewers.is_empty() {
            format!("private/{}/matters", watcher.0)
        } else {
            "shared".into()
        };
        write(
            root,
            &folder,
            Matter {
                id: MatterId(format!("project-{i:02}")),
                title: format!("Fixture Project {i:02}"),
                within: None,
                waits_for: if i == 10 {
                    vec![Wait::Matter(MatterId("project-00".into()))]
                } else {
                    vec![]
                },
                doer,
                needed_by: Party::Person(id(0)),
                watcher,
                viewers: viewers.into_iter().collect(),
                due: None,
                source: None,
                state: if i == 10 { State::Done } else { State::Open },
                herder: None,
            },
        );
    }
    files
}

struct Browser {
    http: Client,
    issuer: String,
}

impl Browser {
    async fn get(&self, path: &str, cookie: &str) -> Response {
        self.http
            .get(format!("{}{path}", self.issuer))
            .header("Cookie", cookie)
            .send()
            .await
            .unwrap()
    }

    async fn post(&self, path: &str, cookie: &str, form: &[(&str, &str)]) -> Response {
        self.http
            .post(format!("{}{path}", self.issuer))
            .header("Origin", &self.issuer)
            .header("Cookie", cookie)
            .form(form)
            .send()
            .await
            .unwrap()
    }

    async fn sign_in(&self, link: &str) -> String {
        let response = self
            .post("/page/sign-in", "", &[("invitation", link)])
            .await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        response.headers()["set-cookie"]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .into()
    }
}

#[tokio::test]
async fn firm_roles_and_first_sign_in_keep_private_work_closed() {
    let temp = tempfile::tempdir().unwrap();
    let files = fixture(&temp.path().join("data"));
    let auth = temp.path().join("auth");
    fs::DirBuilder::new().mode(0o700).create(&auth).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let issuer = format!("http://{}", listener.local_addr().unwrap());
    let oauth = OAuth::open(&auth, &issuer, &[]).unwrap();
    let stop = CancellationToken::new();
    let job = tokio::spawn(server::serve(listener, files, oauth.clone(), stop.clone()));
    let browser = Browser {
        issuer,
        http: Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap(),
    };
    let team = "/?tab=firm";
    let invite = "/page/firm/invite";
    let admin = browser.sign_in(&oauth.invite(&id(0), 3600).unwrap()).await;
    let manager = browser.sign_in(&oauth.invite(&id(1), 3600).unwrap()).await;
    let employee = browser.sign_in(&oauth.invite(&id(2), 3600).unwrap()).await;
    let owner = browser.sign_in(&oauth.invite(&id(3), 3600).unwrap()).await;
    // Once established, even revocation cannot make an account enrollable again.
    let _ = oauth.invite(&id(18), 3600).unwrap();
    oauth.revoke(&id(18)).unwrap();

    for (cookie, role, groups, projects) in [
        (
            &admin,
            "Администратор",
            vec!["Firm", "East", "West"],
            vec![10, 11, 12, 13, 14, 20, 21, 22, 23, 24],
        ),
        (
            &manager,
            "Руководитель",
            vec!["Firm", "East"],
            vec![10, 11, 12, 13, 14, 15, 16, 17, 18],
        ),
        (&employee, "Сотрудник", vec!["Firm", "East"], vec![10]),
    ] {
        let response = browser.get(team, cookie).await;
        assert_eq!(response.status(), StatusCode::OK);
        let html = response.text().await.unwrap();
        assert!(html.contains(role));
        assert!(html.contains("Fixture Staff 02"));
        for name in ["Firm", "East", "West"] {
            assert_eq!(
                html.contains(&format!("Invented {name}")),
                groups.contains(&name)
            );
        }
        for i in 0..30 {
            assert_eq!(
                html.contains(&format!("Fixture Project {i:02}")),
                projects.contains(&i),
                "{role}, project {i:02}"
            );
        }
        assert!(html.contains("Готово"));
        assert!(!html.contains("private@example.test"));
        assert_eq!(
            html.matches("Создать приглашение").count(),
            usize::from(cookie == &admin)
        );
        let private = browser.get("/?tab=firm&matter=project-00", cookie).await;
        let missing = browser.get("/?tab=firm&matter=missing", cookie).await;
        assert_eq!(private.status(), StatusCode::NOT_FOUND);
        assert_eq!(private.status(), missing.status());
        assert_eq!(private.text().await.unwrap(), missing.text().await.unwrap());
    }
    assert!(
        browser
            .get("/?tab=project", &owner)
            .await
            .text()
            .await
            .unwrap()
            .contains("Fixture Project 00")
    );
    assert!(
        browser
            .get("/?tab=project", &manager)
            .await
            .text()
            .await
            .unwrap()
            .contains("Fixture Project 20")
    );

    for (cookie, person, status) in [
        ("", id(19), StatusCode::UNAUTHORIZED),
        (&manager, id(19), StatusCode::NOT_FOUND),
        (&employee, id(19), StatusCode::NOT_FOUND),
        (&admin, id(3), StatusCode::NOT_FOUND),
        (&admin, id(4), StatusCode::NOT_FOUND),
        (&admin, id(17), StatusCode::NOT_FOUND),
        (&admin, id(18), StatusCode::NOT_FOUND),
    ] {
        let response = browser.post(invite, cookie, &[("person", &person.0)]).await;
        assert_eq!(response.status(), status);
    }
    let person = id(19);
    let response = browser.post(invite, &admin, &[("person", &person.0)]).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["cache-control"], "no-store");
    let link_from = |html: String| {
        html.split_once("/signin#")
            .unwrap()
            .1
            .split('"')
            .next()
            .unwrap()
            .to_owned()
    };
    let key = link_from(response.text().await.unwrap());
    let canceled = browser
        .post(invite, &admin, &[("person", &person.0), ("cancel", &key)])
        .await;
    assert_eq!(canceled.status(), StatusCode::SEE_OTHER);
    let canceled = browser
        .post("/page/sign-in", "", &[("invitation", &key)])
        .await;
    assert_eq!(canceled.status(), StatusCode::BAD_REQUEST);

    let response = browser.post(invite, &admin, &[("person", &person.0)]).await;
    assert_eq!(response.status(), StatusCode::OK);
    let key = link_from(response.text().await.unwrap());
    let link = format!("{}/signin#{key}", browser.issuer);
    let path = "/signin";
    let landing = browser.get(path, "").await;
    assert_eq!(landing.status(), StatusCode::OK);
    assert!(landing.text().await.unwrap().contains("/page/sign-in"));
    let pending_vault = temp.path().join("data/private").join(&person.0);
    fs::write(pending_vault.join("reminders.json"), "{}").unwrap();
    let blocked = browser
        .post("/page/sign-in", "", &[("invitation", &link)])
        .await;
    assert_eq!(blocked.status(), StatusCode::BAD_REQUEST);
    fs::remove_file(pending_vault.join("reminders.json")).unwrap();
    let roles = temp.path().join("data/directory/memberships.json");
    let original = fs::read(&roles).unwrap();
    let mut changed: Vec<Membership> = serde_json::from_slice(&original).unwrap();
    changed[0].role = Role::Manager;
    fs::write(&roles, serde_json::to_vec(&changed).unwrap()).unwrap();
    let stale = browser
        .post("/page/sign-in", "", &[("invitation", &link)])
        .await;
    assert_eq!(stale.status(), StatusCode::BAD_REQUEST);
    fs::write(&roles, original).unwrap();
    let joined = browser.sign_in(&link).await;
    let html = browser.get(team, &joined).await.text().await.unwrap();
    assert!(html.contains("Invented West") && html.contains("Fixture Staff 19"));
    assert!(!html.contains("Invented East") && !html.contains("Fixture Project 00"));
    assert_eq!(
        browser
            .post("/page/sign-in", "", &[("invitation", &link)])
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        browser
            .post(invite, &admin, &[("person", &person.0)])
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    stop.cancel();
    job.await.unwrap().unwrap();
}
