//! What to say now: from matters, the directory, what was already said, the
//! time and the settings of each addressee, the list of occasions to write
//! about and to whom. No texts here: a model writes them later.

use crate::Millis;
use crate::matters::{Matter, MatterId, Party, State, Wait, is_external, may_see};
use crate::occasions::{AgentId, Decision, Occasion, Standing, claim};
use crate::people::{Directory, GroupId, PersonId};
use std::collections::{BTreeMap, BTreeSet};

const MINUTE_MS: Millis = 60_000;
const DAY_MS: Millis = 24 * 60 * MINUTE_MS;

/// How one person wants to be written to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    /// Minutes east of UTC.
    pub offset_min: i32,
    /// Quiet hours as local minutes of the day; `start > end` crosses midnight,
    /// `start == end` means no quiet hours.
    pub quiet_start_min: u32,
    pub quiet_end_min: u32,
    pub max_per_day: usize,
    /// How long before the due date to ask whoever does it.
    pub ask_before: Millis,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            offset_min: 0,
            quiet_start_min: 22 * 60,
            quiet_end_min: 8 * 60,
            max_per_day: 5,
            ask_before: DAY_MS,
        }
    }
}

/// Who was written to before and what the watchers allowed for good.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Contacts {
    /// Outsiders who already got a letter in our name.
    pub written: BTreeSet<PersonId>,
    /// `(watcher, outsider)`: later letters go without a question.
    pub allowed: BTreeSet<(PersonId, PersonId)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// To the watcher: it is overdue.
    Overdue,
    /// To the watcher: it is due today.
    DueToday,
    /// To the watcher: the one waited for has answered.
    Answered,
    /// To the doer from outside: "you promised ...".
    Ask,
}

impl Kind {
    fn urgency(self) -> u8 {
        match self {
            Kind::Overdue => 0,
            Kind::DueToday => 1,
            Kind::Answered => 2,
            Kind::Ask => 3,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Say {
    pub occasion: Occasion,
    pub to: PersonId,
    pub kind: Kind,
    /// The watcher who must confirm the letter before it goes out.
    pub confirm_by: Option<PersonId>,
    pub due: Option<Millis>,
}

/// Everything the decision reads. All of it is passed in.
pub struct Input<'a> {
    pub matters: &'a [Matter],
    pub directory: &'a Directory,
    /// Our own group: whoever has no role in it is from outside.
    pub home: &'a GroupId,
    /// The agent that asks; its own fresh claims are still its own.
    pub agent: &'a AgentId,
    pub standings: &'a BTreeMap<Occasion, Standing>,
    pub contacts: &'a Contacts,
    pub settings: &'a BTreeMap<PersonId, Settings>,
    /// Messages already sent today to each person.
    pub sent_today: &'a BTreeMap<PersonId, usize>,
    pub now: Millis,
}

fn local(settings: &Settings, at: Millis) -> Millis {
    at + Millis::from(settings.offset_min) * MINUTE_MS
}

/// `YYYY-MM-DD` of a local moment.
fn date(local: Millis) -> String {
    let z = local.div_euclid(DAY_MS) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

fn in_quiet_hours(settings: &Settings, now: Millis) -> bool {
    let minute = (local(settings, now).rem_euclid(DAY_MS) / MINUTE_MS) as u32;
    let (start, end) = (settings.quiet_start_min, settings.quiet_end_min);
    match start.cmp(&end) {
        std::cmp::Ordering::Equal => false,
        std::cmp::Ordering::Less => (start..end).contains(&minute),
        std::cmp::Ordering::Greater => minute >= start || minute < end,
    }
}

fn occasion(matter: &MatterId, reason: String) -> Occasion {
    Occasion {
        matter: matter.clone(),
        reason,
    }
}

/// A letter of this matter to the very person waited for got an answer.
fn answered(input: &Input, matter: &Matter) -> Option<String> {
    input.standings.iter().find_map(|(occasion, standing)| {
        let asked = occasion.matter == matter.id && occasion.reason.starts_with("ask:");
        let from_awaited = matches!(
            standing,
            Standing::Said { to, answer: Some(_), .. }
                if matter.waits_for.contains(&Wait::AnswerFrom(to.clone()))
        );
        (asked && from_awaited).then(|| occasion.reason.clone())
    })
}

fn candidates(
    input: &Input,
    matter: &Matter,
    settings_of: &dyn Fn(&PersonId) -> Settings,
) -> Vec<Say> {
    let mut found = Vec::new();
    let watcher = &matter.watcher;
    let ours = settings_of(watcher);
    let now_day = local(&ours, input.now).div_euclid(DAY_MS);
    let say = |reason: String, to: &PersonId, kind, confirm_by| Say {
        occasion: occasion(&matter.id, reason),
        to: to.clone(),
        kind,
        confirm_by,
        due: matter.due,
    };
    if let Some(due) = matter.due {
        let due_day = local(&ours, due).div_euclid(DAY_MS);
        let label = date(local(&ours, due));
        if due_day == now_day {
            found.push(say(format!("due:{label}"), watcher, Kind::DueToday, None));
        } else if due_day < now_day {
            found.push(say(
                format!("overdue:{label}"),
                watcher,
                Kind::Overdue,
                None,
            ));
        }
        if let Party::Person(doer) = &matter.doer {
            let theirs = settings_of(doer);
            let outside = is_external(input.directory, matter, input.home, input.now);
            let asks_now = input.now >= due - theirs.ask_before;
            if outside && asks_now {
                let known = input.contacts.written.contains(doer)
                    && input
                        .contacts
                        .allowed
                        .contains(&(watcher.clone(), doer.clone()));
                let confirm = (!known).then(|| watcher.clone());
                let label = date(local(&theirs, due));
                found.push(say(format!("ask:{label}"), doer, Kind::Ask, confirm));
            }
        }
    }
    if let Some(ask) = answered(input, matter) {
        found.push(say(
            format!("answered:{ask}"),
            watcher,
            Kind::Answered,
            None,
        ));
    }
    found
}

/// The occasions to write about now, each with its addressee, most urgent
/// first within one addressee, then by addressee. A closed or dropped matter
/// says nothing; a said or freshly claimed occasion is never said again.
pub fn what_to_say_now(input: &Input) -> Vec<Say> {
    let defaults = Settings::default();
    let settings_of = |person: &PersonId| input.settings.get(person).unwrap_or(&defaults).clone();
    let mut by_person: BTreeMap<PersonId, Vec<Say>> = BTreeMap::new();
    let open = input
        .matters
        .iter()
        .filter(|matter| matter.state == State::Open);
    for matter in open {
        for say in candidates(input, matter, &settings_of) {
            let stored = input.standings.get(&say.occasion);
            let free = matches!(claim(stored, input.agent, input.now), Decision::Speak(_));
            // An outside doer is asked about their own promise whether or not
            // they may see the matter; the letter carries no more than that.
            let may = say.kind == Kind::Ask || may_see(matter, &say.to);
            if free && may {
                by_person.entry(say.to.clone()).or_default().push(say);
            }
        }
    }
    let mut out = Vec::new();
    for (person, mut list) in by_person {
        let settings = settings_of(&person);
        if in_quiet_hours(&settings, input.now) {
            continue;
        }
        let sent = input.sent_today.get(&person).copied().unwrap_or(0);
        list.sort_by(|a, b| {
            (a.kind.urgency(), a.due, &a.occasion).cmp(&(b.kind.urgency(), b.due, &b.occasion))
        });
        list.truncate(settings.max_per_day.saturating_sub(sent));
        out.extend(list);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::matters::Party;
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
            home: &GroupId("ours".into()),
            agent: &AgentId("dot".into()),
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
    fn a_fresh_claim_of_another_agent_holds_and_a_stale_one_does_not() {
        let mut w = world(vec![matter("act", Some(NOON + H))]);
        let occasion = run(&w)[0].occasion.clone();
        let claimed = |at| Standing::Claimed {
            by: AgentId("inner".into()),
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
}
