use super::*;
use crate::matters::Party;
use crate::occasions::AgentId;
use crate::people::{Group, Membership, Role};

const H: Millis = 60 * MINUTE_MS;
/// 2026-12-30 12:00 UTC.
const NOON: Millis = 1_798_632_000_000;

fn person(id: &str) -> PersonId {
    PersonId(id.into())
}

fn matter(id: &str, due: Option<Millis>) -> Matter {
    Matter {
        id: MatterId(id.into()),
        title: id.into(),
        within: None,
        waits_for: vec![],
        doer: Party::Person(person("peter")),
        needed_by: Party::Person(person("anna")),
        watcher: person("anna"),
        viewers: BTreeSet::from([person("peter")]),
        due,
        source: None,
        state: State::Open,
        herder: None,
    }
}

fn directory(peter_joins: Option<Millis>) -> Directory {
    let membership = |who: &str, since| Membership {
        person: person(who),
        group: GroupId("ours".into()),
        role: Role::Member,
        since,
        until: None,
    };
    let mut memberships = vec![membership("anna", 0), membership("boss", 0)];
    memberships.extend(peter_joins.map(|since| membership("peter", since)));
    Directory {
        people: vec![],
        groups: vec![Group {
            id: GroupId("ours".into()),
            name: "ours".into(),
            within: None,
        }],
        memberships,
    }
}

struct World {
    matters: Vec<Matter>,
    directory: Directory,
    standings: BTreeMap<Occasion, Standing>,
    contacts: Contacts,
    settings: BTreeMap<PersonId, Settings>,
    sent_today: BTreeMap<PersonId, usize>,
    now: Millis,
}

fn world(matters: Vec<Matter>) -> World {
    World {
        matters,
        directory: directory(None),
        standings: BTreeMap::new(),
        contacts: Contacts::default(),
        settings: BTreeMap::new(),
        sent_today: BTreeMap::new(),
        now: NOON,
    }
}

fn run(w: &World) -> Vec<Say> {
    what_to_say_now(&Input {
        matters: &w.matters,
        directory: &w.directory,
        home: Some(&GroupId("ours".into())),
        standings: &w.standings,
        contacts: &w.contacts,
        settings: &w.settings,
        sent_today: &w.sent_today,
        now: w.now,
    })
}

fn view(says: &[Say]) -> Vec<(String, String, Kind, bool)> {
    says.iter()
        .map(|s| {
            (
                s.to.0.clone(),
                s.occasion.matter.0.clone(),
                s.kind,
                s.confirm_by.is_some(),
            )
        })
        .collect()
}

fn row(to: &str, matter: &str, kind: Kind, confirm: bool) -> (String, String, Kind, bool) {
    (to.into(), matter.into(), kind, confirm)
}

#[test]
fn the_date_is_the_local_day() {
    assert_eq!(date(NOON), "2026-12-30");
    assert_eq!(date(0), "1970-01-01");
    assert_eq!(date(NOON + 12 * H), "2026-12-31");
    assert_eq!(date(-1), "1969-12-31");
}

#[test]
fn due_today_goes_to_the_watcher_and_overdue_too() {
    let w = world(vec![
        matter("today", Some(NOON + 3 * H)),
        matter("late", Some(NOON - 30 * H)),
        matter("far", Some(NOON + 5 * DAY_MS)),
    ]);
    let got: Vec<_> = view(&run(&w))
        .into_iter()
        .filter(|r| r.0 == "anna")
        .collect();
    assert_eq!(
        got,
        vec![
            row("anna", "late", Kind::Overdue, false),
            row("anna", "today", Kind::DueToday, false),
        ]
    );
}

#[test]
fn an_outside_doer_is_asked_ahead_of_the_due_date_by_their_settings() {
    let mut w = world(vec![matter("act", Some(NOON + 30 * H))]);
    assert!(run(&w).is_empty(), "30 hours is before the default day");
    w.settings.insert(
        person("peter"),
        Settings {
            ask_before: 2 * DAY_MS,
            ..Settings::default()
        },
    );
    assert_eq!(view(&run(&w)), vec![row("peter", "act", Kind::Ask, true)]);
}

#[test]
fn the_first_letter_to_an_outsider_is_confirmed_later_ones_unless_allowed() {
    let mut w = world(vec![matter("act", Some(NOON + 3 * H))]);
    let ask = |w: &World| {
        run(w)
            .into_iter()
            .find(|s| s.kind == Kind::Ask)
            .expect("the doer is asked")
    };
    assert_eq!(ask(&w).confirm_by, Some(person("anna")));
    // Allowed in advance, but nothing was written yet: still the first letter.
    w.contacts.allowed.insert((person("anna"), person("peter")));
    assert_eq!(ask(&w).confirm_by, Some(person("anna")));
    // Written before, not allowed for good: ask again.
    w.contacts.allowed.clear();
    w.contacts.written.insert(person("peter"));
    assert_eq!(ask(&w).confirm_by, Some(person("anna")));
    // Written before and allowed for good: no question.
    w.contacts.allowed.insert((person("anna"), person("peter")));
    assert_eq!(ask(&w).confirm_by, None);
    // Allowed by somebody else does not count.
    w.contacts.allowed = BTreeSet::from([(person("boss"), person("peter"))]);
    assert_eq!(ask(&w).confirm_by, Some(person("anna")));
}

#[test]
fn closed_and_dropped_matters_say_nothing() {
    for state in [State::Done, State::Dropped] {
        let mut m = matter("act", Some(NOON - DAY_MS));
        m.state = state;
        assert!(run(&world(vec![m])).is_empty());
    }
}

#[test]
fn what_was_said_is_not_said_again_but_a_new_date_is_a_new_reason() {
    let mut w = world(vec![matter("act", Some(NOON - 30 * H))]);
    let first = run(&w);
    assert_eq!(first.len(), 2);
    for say in &first {
        w.standings.insert(
            say.occasion.clone(),
            Standing::Said {
                by: AgentId("inner".into()),
                to: say.to.clone(),
                text: "x".into(),
                answer: None,
            },
        );
    }
    assert!(run(&w).is_empty());
    // The person answered with a new date, and that day is today.
    w.matters[0].due = Some(NOON + H);
    let again = run(&w);
    assert_eq!(
        view(&again),
        vec![
            row("anna", "act", Kind::DueToday, false),
            row("peter", "act", Kind::Ask, true),
        ]
    );
    assert_ne!(again[0].occasion, first[0].occasion);
}

#[test]
fn a_fresh_claim_of_the_same_agent_holds_and_a_stale_one_does_not() {
    let mut w = world(vec![matter("act", Some(NOON + H))]);
    let occasion = run(&w)[0].occasion.clone();
    let claimed = |at| Standing::Claimed {
        by: AgentId("dot".into()),
        at,
    };
    w.standings.insert(occasion.clone(), claimed(NOON - 1000));
    assert!(run(&w).iter().all(|s| s.occasion != occasion));
    w.standings.insert(
        occasion.clone(),
        claimed(NOON - crate::occasions::CLAIM_TTL_MS),
    );
    assert!(run(&w).iter().any(|s| s.occasion == occasion));
}

#[test]
fn an_answer_from_whoever_was_waited_for_tells_the_watcher() {
    let mut m = matter("act", Some(NOON + 20 * DAY_MS));
    m.waits_for = vec![Wait::AnswerFrom(person("peter"))];
    let mut w = world(vec![m]);
    assert!(run(&w).is_empty());
    let ask = Occasion {
        matter: MatterId("act".into()),
        reason: "ask:2027-01-19".into(),
    };
    w.standings.insert(
        ask,
        Standing::Said {
            by: AgentId("dot".into()),
            to: person("peter"),
            text: "x".into(),
            answer: Some("Monday".into()),
        },
    );
    assert_eq!(
        view(&run(&w)),
        vec![row("anna", "act", Kind::Answered, false)]
    );
}

#[test]
fn an_answer_of_somebody_else_does_not_wake_the_watcher() {
    let mut m = matter("act", Some(NOON + 20 * DAY_MS));
    m.waits_for = vec![Wait::AnswerFrom(person("peter"))];
    let mut w = world(vec![m]);
    w.standings.insert(
        Occasion {
            matter: MatterId("act".into()),
            reason: "ask:2027-01-19".into(),
        },
        Standing::Said {
            by: AgentId("dot".into()),
            to: person("carol"),
            text: "x".into(),
            answer: Some("Monday".into()),
        },
    );
    assert!(run(&w).is_empty());
}

#[test]
fn a_private_matter_still_asks_its_outside_doer_and_nobody_else() {
    let mut m = matter("act", Some(NOON + H));
    m.viewers.clear();
    let mut w = world(vec![m]);
    w.directory = directory(None);
    let got = view(&run(&w));
    assert_eq!(
        got,
        vec![
            row("anna", "act", Kind::DueToday, false),
            row("peter", "act", Kind::Ask, true),
        ]
    );
    // The same matter says nothing to a person who is neither watcher nor
    // outside doer, whoever else may not see it.
    w.matters[0].doer = Party::Person(person("boss"));
    let got = view(&run(&w));
    assert_eq!(got, vec![row("anna", "act", Kind::DueToday, false)]);
}

#[test]
fn private_matters_go_only_to_those_who_may_see_them() {
    let mut m = matter("act", Some(NOON + H));
    m.doer = Party::Person(person("boss")); // one of us, so never "asked"
    m.viewers.clear();
    assert_eq!(
        view(&run(&world(vec![m]))),
        vec![row("anna", "act", Kind::DueToday, false)]
    );
    // A watcher who is not the addressee of anything else stays untouched too.
    let mut other = matter("boss-act", Some(NOON + H));
    other.watcher = person("boss");
    other.doer = Party::Person(person("anna"));
    other.viewers.clear();
    let got = view(&run(&world(vec![other])));
    assert_eq!(got, vec![row("boss", "boss-act", Kind::DueToday, false)]);
}

#[test]
fn quiet_hours_across_midnight_follow_the_local_clock() {
    let mut w = world(vec![]);
    w.settings.insert(
        person("anna"),
        Settings {
            offset_min: 180, // local = UTC+3
            quiet_start_min: 23 * 60,
            quiet_end_min: 7 * 60,
            ..Settings::default()
        },
    );
    // 2026-12-30 00:00 UTC is 03:00 local.
    let midnight = NOON - 12 * H;
    let mut speaks = |utc_hour: i64| {
        w.now = midnight + utc_hour * H;
        w.matters = vec![matter("act", Some(w.now))];
        run(&w).iter().any(|s| s.to == person("anna"))
    };
    // Local 03:00, 06:59 are quiet; 07:00 and 22:59 speak; 23:00 is quiet.
    assert!(!speaks(0));
    assert!(speaks(4));
    assert!(speaks(19));
    assert!(!speaks(20));
    assert!(!speaks(23));
    let mut w2 = w;
    w2.now = midnight + 4 * H - MINUTE_MS;
    w2.matters = vec![matter("act", Some(w2.now))];
    assert!(run(&w2).iter().all(|s| s.to != person("anna")));
}

#[test]
fn quiet_hours_inside_one_day_and_none() {
    let s = |a, b| Settings {
        quiet_start_min: a,
        quiet_end_min: b,
        ..Settings::default()
    };
    assert!(in_quiet_hours(&s(600, 700), NOON - 2 * H)); // 10:00
    assert!(!in_quiet_hours(&s(600, 700), NOON)); // 12:00
    assert!(!in_quiet_hours(&s(0, 0), NOON));
}

#[test]
fn the_daily_limit_keeps_the_most_urgent() {
    let mut w = world(vec![
        matter("a-today", Some(NOON + H)),
        matter("b-late-3", Some(NOON - 3 * DAY_MS)),
        matter("c-late-1", Some(NOON - 30 * H)),
    ]);
    w.settings.insert(
        person("anna"),
        Settings {
            max_per_day: 2,
            ..Settings::default()
        },
    );
    let names = |w: &World| -> Vec<String> {
        run(w)
            .iter()
            .filter(|s| s.to == person("anna"))
            .map(|s| s.occasion.matter.0.clone())
            .collect()
    };
    assert_eq!(names(&w), vec!["b-late-3", "c-late-1"]);
    w.sent_today.insert(person("anna"), 1);
    assert_eq!(names(&w), vec!["b-late-3"]);
    w.sent_today.insert(person("anna"), 2);
    assert!(names(&w).is_empty());
}

#[test]
fn a_counterparty_who_becomes_a_member_is_no_longer_asked_through_the_watcher() {
    let mut w = world(vec![matter("act", Some(NOON + H))]);
    w.directory = directory(Some(NOON + 1)); // joins after now
    assert_eq!(
        view(&run(&w)),
        vec![
            row("anna", "act", Kind::DueToday, false),
            row("peter", "act", Kind::Ask, true),
        ]
    );
    w.now = NOON + 2; // now a member
    assert_eq!(
        view(&run(&w)),
        vec![row("anna", "act", Kind::DueToday, false)]
    );
}

#[test]
fn the_watchers_own_work_is_not_an_outside_letter() {
    let mut own = matter("own", Some(NOON));
    own.doer = Party::Person(own.watcher.clone());
    let mut w = world(vec![own]);
    w.directory = Directory::default();
    assert_eq!(view(&run(&w)), [row("anna", "own", Kind::DueToday, false)]);
}
