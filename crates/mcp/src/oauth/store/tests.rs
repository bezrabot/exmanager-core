use super::*;
use crate::oauth::Method;
use oxide_auth::primitives::scope::Scope;

const DAY: i64 = 24 * 60 * 60;

fn store() -> (tempfile::TempDir, Store) {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    let store = Store::open(dir.path(), "http://127.0.0.1:1").unwrap();
    (dir, store)
}

fn client(store: &Store, id: &str, now: i64) {
    let record = ClientRecord {
        name: "Invented".into(),
        redirects: vec!["https://example.test/cb".into()],
        secret_hash: None,
        method: Method::None,
    };
    store
        .write(now, |tx| Store::register(tx, id, &record, now, false))
        .unwrap();
}

fn grant(now: i64) -> Grant {
    Grant {
        owner_id: "invented-account".into(),
        client_id: "c".into(),
        extensions: Extensions::new(),
        redirect_uri: "https://example.test/cb".parse().unwrap(),
        scope: "mcp".parse::<Scope>().unwrap(),
        until: DateTime::from_timestamp(now, 0).unwrap(),
    }
}

fn ledger<'a>(tx: &'a Transaction<'a>, now: i64) -> Ledger<'a> {
    Ledger {
        conn: tx,
        now,
        redirect: None,
    }
}

fn sign_in(store: &Store, now: i64) -> IssuedToken {
    store
        .write(now, |tx| Ok(ledger(tx, now).issue(grant(now)).unwrap()))
        .unwrap()
}

fn refresh(store: &Store, token: &str, now: i64) -> Option<RefreshedToken> {
    store
        .write(now, |tx| {
            let mut l = ledger(tx, now);
            l.end_replayed_family(token, "c")?;
            Ok(l.recover_refresh(token)
                .unwrap()
                .and_then(|g| l.refresh(token, g).ok()))
        })
        .unwrap()
}

fn works(store: &Store, token: &str, kind: &str, now: i64) -> bool {
    let conn = store.connection().unwrap();
    Store::owner(&conn, token, kind, now).unwrap().is_some()
}

#[test]
fn every_refresh_moves_the_end_thirty_days_on() {
    let (_dir, store) = store();
    let first = sign_in(&store, 1_000);
    let day20 = 1_000 + 20 * DAY;
    let second = refresh(&store, first.refresh.as_ref().unwrap(), day20).unwrap();
    // Day 40 is past the first end (day 30) but inside the moved one (day 50).
    let day40 = 1_000 + 40 * DAY;
    assert!(works(
        &store,
        second.refresh.as_ref().unwrap(),
        "refresh",
        day40
    ));
    let third = refresh(&store, second.refresh.as_ref().unwrap(), day40);
    assert!(third.is_some());
    // Away for more than 30 days: signed out.
    let gone = day40 + 31 * DAY;
    assert!(refresh(&store, third.unwrap().refresh.as_ref().unwrap(), gone).is_none());
}

#[test]
fn a_repeat_within_sixty_seconds_gets_a_working_pair_in_the_same_family() {
    let (_dir, store) = store();
    let first = sign_in(&store, 1_000);
    let spent = first.refresh.clone().unwrap();
    let lost = refresh(&store, &spent, 2_000).unwrap();
    let again = refresh(&store, &spent, 2_059).expect("repeat inside the grace");
    assert!(works(&store, &again.token, "access", 2_059));
    assert!(works(
        &store,
        again.refresh.as_ref().unwrap(),
        "refresh",
        2_059
    ));
    // The answer that was lost is still good, so two windows both go on.
    assert!(works(
        &store,
        lost.refresh.as_ref().unwrap(),
        "refresh",
        2_059
    ));
    // Same family: the next repeat after the grace ends all of it.
    assert!(refresh(&store, &spent, 2_000 + 60 + 61).is_none());
    assert!(!works(
        &store,
        again.refresh.as_ref().unwrap(),
        "refresh",
        2_200
    ));
    assert!(!works(&store, &again.token, "access", 2_200));
}

#[test]
fn a_repeat_does_not_open_the_sixty_seconds_anew() {
    let (_dir, store) = store();
    let first = sign_in(&store, 1_000);
    let spent = first.refresh.clone().unwrap();
    refresh(&store, &spent, 2_000).unwrap();
    let again = refresh(&store, &spent, 2_050).expect("repeat inside the grace");
    assert!(refresh(&store, &spent, 2_100).is_none());
    assert!(!works(&store, &again.token, "access", 2_101));
}

#[test]
fn a_repeat_after_sixty_seconds_ends_the_family() {
    let (_dir, store) = store();
    let first = sign_in(&store, 1_000);
    let spent = first.refresh.clone().unwrap();
    let next = refresh(&store, &spent, 2_000).unwrap();
    assert!(refresh(&store, &spent, 2_061).is_none());
    assert!(!works(
        &store,
        next.refresh.as_ref().unwrap(),
        "refresh",
        2_062
    ));
}

#[test]
fn clients_without_a_grant_go_after_a_day() {
    let (_dir, store) = store();
    client(&store, "idle", 1_000);
    client(&store, "used", 1_000);
    store
        .write(1_100, |tx| {
            let mut l = ledger(tx, 1_100);
            let mut g = grant(1_100);
            g.client_id = "used".into();
            l.authorize(g).unwrap();
            Ok(())
        })
        .unwrap();
    let has = |id: &str| {
        let conn = store.connection().unwrap();
        Store::client(&conn, id).unwrap().is_some()
    };
    store.write(1_000 + DAY - 1, |_| Ok(())).unwrap();
    assert!(has("idle") && has("used"));
    store.write(1_000 + DAY + 1, |_| Ok(())).unwrap();
    assert!(!has("idle"));
    assert!(has("used"));
}

#[test]
fn registration_budget_rejects_at_and_above_the_limit() {
    assert!(admits_registration(0));
    assert!(admits_registration(REGISTRATION_LIMIT - 1));
    assert!(!admits_registration(REGISTRATION_LIMIT));
    assert!(!admits_registration(REGISTRATION_LIMIT + 1));
}
