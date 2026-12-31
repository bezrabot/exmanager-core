//! What one person is shown. Everything here passes `may_see`: a hidden matter
//! is absent from lists, counts, search, paths and links, as if it did not
//! exist.

mod wait_cycles;

use crate::book::{Book, Find, Holding, Refusal, find_visible, holding, waiting_finds};
use exmanager_core::Millis;
use exmanager_core::matters::{
    HerderWork, Matter, MatterId, Party, State, Wait, WorkState, may_see,
};
use exmanager_core::people::{GroupId, PersonId};
use serde::Serialize;
use std::collections::BTreeSet;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Step {
    pub id: String,
    pub title: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct MatterView {
    pub id: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
    pub state: &'static str,
    /// Whether this open matter has no outstanding waits visible to the caller.
    pub startable: bool,
    /// The visible matters above it, the top first. A hidden one ends the path.
    pub path: Vec<Step>,
    pub open_sub_matters: usize,
    pub waits_for: Vec<String>,
    pub doer: String,
    pub needed_by: String,
    pub watcher: String,
    pub shared_with: Vec<String>,
    pub due: Option<i64>,
    pub source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub herder: Option<HerderWork>,
}

pub fn party(party: &Party) -> String {
    match party {
        Party::Person(PersonId(id)) => format!("person:{id}"),
        Party::Group(GroupId(id)) => format!("group:{id}"),
    }
}

/// `person:anna`, `group:sales`, or a bare id meaning a person.
pub fn parse_party(text: &str) -> Party {
    match text.split_once(':') {
        Some(("group", id)) => Party::Group(GroupId(id.into())),
        Some(("person", id)) => Party::Person(PersonId(id.into())),
        _ => Party::Person(PersonId(text.into())),
    }
}

pub fn state_name(state: State) -> &'static str {
    match state {
        State::Open => "open",
        State::Done => "done",
        State::Dropped => "dropped",
    }
}

pub fn parse_state(text: &str) -> Result<State, Refusal> {
    match text {
        "open" => Ok(State::Open),
        "done" => Ok(State::Done),
        "dropped" => Ok(State::Dropped),
        other => Err(Refusal::Invalid(format!(
            "state {other} is not one of open, done, dropped"
        ))),
    }
}

fn visible<'a>(book: &'a Book, caller: &'a PersonId) -> impl Iterator<Item = &'a Matter> + 'a {
    book.matters.iter().filter(move |m| may_see(m, caller))
}

fn path(book: &Book, caller: &PersonId, matter: &Matter) -> Vec<Step> {
    let mut seen = BTreeSet::from([&matter.id]);
    let mut steps = Vec::new();
    let mut next = matter.within.as_ref();
    while let Some(id) = next.filter(|id| seen.insert(*id)) {
        let Some(above) = visible(book, caller).find(|m| m.id == *id) else {
            break;
        };
        steps.push(Step {
            id: above.id.0.clone(),
            title: above.title.clone(),
        });
        next = above.within.as_ref();
    }
    steps.reverse();
    steps
}

fn wait(book: &Book, caller: &PersonId, wait: &Wait) -> Option<String> {
    match wait {
        Wait::Matter(MatterId(id)) => find_visible(book, caller, id)
            .ok()
            .map(|m| format!("matter:{id}:{}", m.title)),
        Wait::Until(at) => Some(format!("until:{at}")),
        Wait::AnswerFrom(PersonId(id)) => Some(format!("answer:{id}")),
    }
}

fn startable(book: &Book, caller: &PersonId, matter: &Matter, now: Millis) -> bool {
    matter.state == State::Open
        && matter
            .herder
            .as_ref()
            .is_none_or(|work| work.state == WorkState::Cancelled)
        && !matter.waits_for.iter().any(|wait| match wait {
            Wait::Matter(id) => {
                find_visible(book, caller, &id.0).is_ok_and(|target| target.state == State::Open)
            }
            Wait::Until(at) => now < *at,
            Wait::AnswerFrom(_) => true,
        })
}

pub fn view(book: &Book, caller: &PersonId, matter: &Matter, now: Millis) -> MatterView {
    let doer_warning = match &matter.doer {
        Party::Person(person) if !may_see(matter, person) => {
            Some(format!("{} does not see this matter; share it?", person.0))
        }
        _ => None,
    };
    let cycle_warning = wait_cycles::warning(book, caller, matter);
    let warning = match (doer_warning, cycle_warning) {
        (Some(doer), Some(cycle)) => Some(format!("{doer} {cycle}")),
        (doer, cycle) => doer.or(cycle),
    };
    MatterView {
        id: matter.id.0.clone(),
        title: matter.title.clone(),
        warning,
        state: state_name(matter.state),
        startable: startable(book, caller, matter, now),
        path: path(book, caller, matter),
        open_sub_matters: visible(book, caller)
            .filter(|m| m.within.as_ref() == Some(&matter.id) && m.state == State::Open)
            .count(),
        waits_for: matter
            .waits_for
            .iter()
            .filter_map(|w| wait(book, caller, w))
            .collect(),
        doer: party(&matter.doer),
        needed_by: party(&matter.needed_by),
        watcher: matter.watcher.0.clone(),
        shared_with: matter.viewers.iter().map(|p| p.0.clone()).collect(),
        due: matter.due,
        source: matter.source.clone(),
        herder: matter.herder.clone().filter(|_| &matter.watcher == caller),
    }
}

/// Which matters to list.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Filter {
    /// Only the matters directly within this one; none: every visible matter.
    pub within: Option<String>,
    /// Closed ones too.
    pub all_states: bool,
    /// `Mine`: only what the caller does; `Free`: only what nobody else holds.
    pub held: Option<Holding>,
}

/// `mine` or `free` for the [`Filter::held`] field.
pub fn parse_held(text: &str) -> Result<Holding, Refusal> {
    match text {
        "mine" => Ok(Holding::Mine),
        "free" => Ok(Holding::Free),
        other => Err(Refusal::Invalid(format!(
            "held {other} is not one of mine, free"
        ))),
    }
}

pub fn list(
    book: &Book,
    caller: &PersonId,
    filter: &Filter,
    now: Millis,
) -> Result<Vec<MatterView>, Refusal> {
    let within = match &filter.within {
        Some(id) => Some(find_visible(book, caller, id)?.id.clone()),
        None => None,
    };
    Ok(visible(book, caller)
        .filter(|m| within.is_none() || m.within == within)
        .filter(|m| filter.all_states || m.state == State::Open)
        .filter(|m| {
            filter.held.as_ref().is_none_or(|held| match held {
                // `free` also shows what the caller holds: nobody else holds it.
                Holding::Mine => holding(m, caller) == Holding::Mine,
                Holding::Free => !matches!(holding(m, caller), Holding::Theirs(_)),
                // `theirs` is never parsed from a request; nothing to show.
                Holding::Theirs(_) => false,
            })
        })
        .map(|m| view(book, caller, m, now))
        .collect())
}

/// Matters whose title or source holds every word, any case.
pub fn search(book: &Book, caller: &PersonId, text: &str, now: Millis) -> Vec<MatterView> {
    let words: Vec<String> = text.split_whitespace().map(str::to_lowercase).collect();
    visible(book, caller)
        .filter(|m| {
            let hay = format!("{} {}", m.title, m.source.as_deref().unwrap_or("")).to_lowercase();
            words.iter().all(|word| hay.contains(word.as_str()))
        })
        .map(|m| view(book, caller, m, now))
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PersonView {
    pub id: String,
    pub name: String,
}

/// The caller, people who share a group with them, and people named in the
/// matters they see. Nobody else.
pub fn people(book: &Book, caller: &PersonId) -> Vec<PersonView> {
    let dir = &book.directory;
    let groups: BTreeSet<&GroupId> = dir
        .memberships
        .iter()
        .filter(|m| m.person == *caller)
        .map(|m| &m.group)
        .collect();
    let mut known: BTreeSet<&PersonId> = dir
        .memberships
        .iter()
        .filter(|m| groups.contains(&m.group))
        .map(|m| &m.person)
        .collect();
    known.insert(caller);
    for matter in visible(book, caller) {
        known.insert(&matter.watcher);
        known.extend(matter.viewers.iter());
        for party in [&matter.doer, &matter.needed_by] {
            if let Party::Person(person) = party {
                known.insert(person);
            }
        }
    }
    known
        .into_iter()
        .map(|id| PersonView {
            id: id.0.clone(),
            name: dir
                .people
                .iter()
                .find(|p| p.id == *id)
                .map_or_else(|| id.0.clone(), |p| p.name.clone()),
        })
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct FindView {
    pub id: String,
    pub text: String,
    pub source: String,
    pub found_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub meeting: Option<crate::meeting::Details>,
}

pub fn finds(book: &Book, caller: &PersonId) -> Vec<FindView> {
    waiting_finds(book, caller)
        .into_iter()
        .map(|f: &Find| FindView {
            id: f.id.clone(),
            text: f.text.clone(),
            source: f.source.clone(),
            found_at: f.found_at,
            meeting: f.meeting.as_deref().cloned(),
        })
        .collect()
}

/// For agents that can't subscribe to events: what waits for the person.
pub fn hint(book: &Book, caller: &PersonId) -> Option<String> {
    match waiting_finds(book, caller).len() {
        0 => None,
        1 => Some("1 find waits for the person's yes: ask the person (tool finds)".into()),
        n => Some(format!(
            "{n} finds wait for the person's yes: ask the person (tool finds)"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::book::tests::{matter, person, two_people};

    fn ids(views: &[MatterView]) -> Vec<&str> {
        views.iter().map(|v| v.id.as_str()).collect()
    }

    #[test]
    fn lists_and_search_hold_only_what_the_person_may_see() {
        let book = two_people();
        let all = Filter::default();
        assert_eq!(
            ids(&list(&book, &person("anna"), &all, 0).unwrap()),
            ["a-top", "a-sub", "shared"]
        );
        assert_eq!(
            ids(&list(&book, &person("boris"), &all, 0).unwrap()),
            ["b-top", "shared"]
        );
        assert_eq!(
            ids(&search(&book, &person("boris"), "TITLE of", 0)),
            ["b-top", "shared"]
        );
        assert!(search(&book, &person("boris"), "a-top", 0).is_empty());
        let within_hidden = Filter {
            within: Some("a-top".into()),
            ..Filter::default()
        };
        assert_eq!(
            list(&book, &person("boris"), &within_hidden, 0),
            Err(Refusal::NotFound("a-top".into()))
        );
    }

    #[test]
    fn a_path_and_counts_end_at_what_is_hidden() {
        let mut book = two_people();
        let mut given = matter("given", "boris", Some("a-sub"));
        given.viewers.insert(person("anna"));
        book.matters.push(given);
        let mut shared_step = matter("b-step", "boris", Some("b-top"));
        shared_step.viewers.insert(person("anna"));
        book.matters.push(shared_step);

        let anna = person("anna");
        let step = find_visible(&book, &anna, "b-step").unwrap();
        assert!(view(&book, &anna, step, 0).path.is_empty());
        let given = find_visible(&book, &anna, "given").unwrap();
        assert_eq!(
            ids_of(&view(&book, &anna, given, 0).path),
            ["a-top", "a-sub"]
        );

        let boris = person("boris");
        let given = find_visible(&book, &boris, "given").unwrap();
        assert!(view(&book, &boris, given, 0).path.is_empty());
        let top = find_visible(&book, &boris, "b-top").unwrap();
        assert_eq!(view(&book, &boris, top, 0).open_sub_matters, 1);
        let a_sub = find_visible(&book, &anna, "a-sub").unwrap();
        assert_eq!(view(&book, &anna, a_sub, 0).open_sub_matters, 1);
    }

    fn ids_of(steps: &[Step]) -> Vec<&str> {
        steps.iter().map(|s| s.id.as_str()).collect()
    }

    #[test]
    fn a_wait_for_a_hidden_matter_is_left_out() {
        let mut book = two_people();
        book.matters[3].waits_for = vec![
            Wait::Matter(MatterId("a-top".into())),
            Wait::AnswerFrom(person("clara")),
        ];
        let shared = &book.matters[3];
        assert_eq!(
            view(&book, &person("boris"), shared, 0).waits_for,
            ["answer:clara"]
        );
        assert_eq!(view(&book, &person("anna"), shared, 0).waits_for.len(), 2);
    }

    #[test]
    fn only_open_matters_without_an_outstanding_visible_wait_can_start() {
        let mut book = two_people();
        let anna = person("anna");
        let boris = person("boris");
        book.matters[3].waits_for = vec![Wait::Matter(MatterId("a-top".into())), Wait::Until(42)];

        assert!(!startable(&book, &anna, &book.matters[3], 42));
        assert!(!startable(&book, &boris, &book.matters[3], 41));
        assert!(startable(&book, &boris, &book.matters[3], 42));

        book.matters[0].state = State::Done;
        assert!(startable(&book, &anna, &book.matters[3], 42));
        book.matters[0].state = State::Dropped;
        assert!(startable(&book, &anna, &book.matters[3], 42));

        book.matters[3].waits_for.push(Wait::AnswerFrom(boris));
        assert!(!startable(&book, &anna, &book.matters[3], 42));
        book.matters[3].waits_for.clear();
        book.matters[3].state = State::Done;
        assert!(!startable(&book, &anna, &book.matters[3], 42));
    }

    #[test]
    fn the_held_filter_shows_what_one_holds_and_what_is_free() {
        let mut book = two_people();
        // Boris holds the shared matter now.
        book.matters[3].doer = Party::Person(person("boris"));
        let held = |who: &str, held: Holding| {
            list(
                &book,
                &person(who),
                &Filter {
                    held: Some(held),
                    ..Filter::default()
                },
                0,
            )
            .unwrap()
            .into_iter()
            .map(|m| m.id)
            .collect::<Vec<String>>()
        };
        assert_eq!(held("boris", Holding::Mine), ["b-top", "shared"]);
        assert_eq!(held("boris", Holding::Free), ["b-top", "shared"]);
        assert_eq!(held("anna", Holding::Mine), ["a-top", "a-sub"]);
        assert_eq!(held("anna", Holding::Free), ["a-top", "a-sub"]);
        assert_eq!(parse_held("mine"), Ok(Holding::Mine));
        assert_eq!(parse_held("free"), Ok(Holding::Free));
        assert!(parse_held("theirs").is_err());
    }

    #[test]
    fn people_are_those_the_person_meets() {
        let mut book = two_people();
        book.matters[2].doer = Party::Person(person("dmitry"));
        let names = |who: &str| -> Vec<String> {
            people(&book, &person(who))
                .into_iter()
                .map(|p| p.id)
                .collect()
        };
        assert_eq!(names("anna"), ["anna", "boris"]);
        assert_eq!(names("boris"), ["anna", "boris", "dmitry"]);
        assert_eq!(names("stranger"), ["stranger"]);
    }

    #[test]
    fn the_hint_counts_only_the_persons_own_finds() {
        let book = two_people();
        assert!(hint(&book, &person("anna")).unwrap().starts_with("1 find"));
        assert_eq!(hint(&book, &person("boris")), None);
        assert_eq!(parse_party("group:x"), Party::Group(GroupId("x".into())));
        assert_eq!(parse_party("anna"), Party::Person(person("anna")));
    }
}
