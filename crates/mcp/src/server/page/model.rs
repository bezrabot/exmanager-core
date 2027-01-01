//! Work only with matters already visible to the caller.

use crate::book::{Book, visible};
use crate::matter_graph::MatterGraph;
use crate::views::{MatterView, graph_view};
use exmanager_core::Millis;
use exmanager_core::matters::{Party, State, Wait};
use exmanager_core::people::PersonId;
use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Tab {
    #[default]
    Today,
    Project,
    Waiting,
    Firm,
    Settings,
}

impl Tab {
    pub(super) fn query(self) -> &'static str {
        match self {
            Self::Today => "today",
            Self::Project => "project",
            Self::Waiting => "waiting",
            Self::Firm => "firm",
            Self::Settings => "settings",
        }
    }
}

pub(super) struct Row {
    pub matter: MatterView,
    /// The signed-in person does it.
    pub mine: bool,
    /// The signed-in person needs it.
    pub for_me: bool,
    pub promise: Option<(String, String)>,
    pub waits: Vec<String>,
    pub prerequisites: Vec<String>,
    pub children: Vec<String>,
}

pub(super) struct Page {
    pub rows: Vec<Row>,
    index: BTreeMap<String, usize>,
}

pub(super) fn party(book: &Book, person: &PersonId, party: &Party) -> String {
    match party {
        Party::Person(id) if id == person => "Вы".into(),
        Party::Person(id) => book
            .directory
            .people
            .iter()
            .find(|p| &p.id == id)
            .map_or_else(|| id.0.clone(), |p| p.name.clone()),
        Party::Group(id) => book
            .directory
            .groups
            .iter()
            .find(|g| &g.id == id)
            .map_or_else(|| id.0.clone(), |g| g.name.clone()),
    }
}

impl Page {
    pub(super) fn new(book: &Book, person: &PersonId, now: Millis) -> Self {
        let graph = MatterGraph::new(visible(book, person));
        let mut rows = Vec::new();
        for full in graph.matters() {
            let matter = graph_view(&graph, person, full, now);
            let open = full.state == State::Open;
            let prerequisites: Vec<_> = graph.prerequisites(&matter.id).collect();
            let waits = prerequisites
                .iter()
                .filter(|m| m.state == State::Open)
                .map(|m| format!("ждёт: {}", m.title))
                .chain(full.waits_for.iter().filter_map(|wait| match wait {
                    Wait::Until(at) if *at > now => Some(format!("Ждём до {}.", date(*at, 0))),
                    Wait::AnswerFrom(id) => Some(format!(
                        "Ждём ответа. Кто должен ответить: {}.",
                        party(book, person, &Party::Person(id.clone()))
                    )),
                    _ => None,
                }))
                .collect();
            let mut children = graph.children_of(&matter.id);
            children.sort_by(|a, b| (&a.title, &a.id.0).cmp(&(&b.title, &b.id.0)));
            let promise = (open && full.doer != full.needed_by).then(|| {
                (
                    party(book, person, &full.needed_by),
                    party(book, person, &full.doer),
                )
            });
            rows.push(Row {
                matter,
                mine: full.doer == Party::Person(person.clone()),
                for_me: full.needed_by == Party::Person(person.clone()),
                promise,
                waits,
                prerequisites: prerequisites.iter().map(|m| m.id.0.clone()).collect(),
                children: children.iter().map(|m| m.id.0.clone()).collect(),
            });
        }
        let path = |row: &Row| {
            row.matter
                .path
                .iter()
                .map(|step| (step.title.clone(), step.id.clone()))
                .chain([(row.matter.title.clone(), row.matter.id.clone())])
                .collect::<Vec<_>>()
        };
        rows.sort_by_cached_key(path);
        let index = rows
            .iter()
            .enumerate()
            .map(|(i, r)| (r.matter.id.clone(), i))
            .collect();
        Self { rows, index }
    }

    pub(super) fn row(&self, id: &str) -> Option<&Row> {
        self.index.get(id).map(|&i| &self.rows[i])
    }
}

pub(super) fn minute(value: &str) -> Option<u32> {
    let (hours, minutes) = value.split_once(':')?;
    if hours.len() != 2
        || minutes.len() != 2
        || !hours
            .bytes()
            .chain(minutes.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let hours: u32 = hours.parse().ok()?;
    let minutes: u32 = minutes.parse().ok()?;
    (hours < 24 && minutes < 60).then_some(hours * 60 + minutes)
}

pub(super) fn date(at: Millis, offset_min: i32) -> String {
    chrono::DateTime::from_timestamp_millis(at.saturating_add(Millis::from(offset_min) * 60_000))
        .map_or_else(
            || "дата не указана".into(),
            |d| d.format("%d.%m.%Y").to_string(),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::book::{NewMatter, add, apply};

    #[test]
    fn today_only_offers_ready_steps_and_private_links_are_absent() {
        let person = PersonId("test-a".into());
        let other = PersonId("test-b".into());
        let mut book = Book::default();
        for (owner, id) in [(&person, "root"), (&person, "step"), (&other, "hidden")] {
            let within = (id == "step").then(|| "root".into());
            let edit = add(
                &book,
                owner,
                id.into(),
                NewMatter {
                    title: id.into(),
                    within,
                    ..Default::default()
                },
            )
            .unwrap();
            apply(&mut book, &edit);
        }
        book.matters[1].waits_for = vec![
            Wait::Matter(exmanager_core::matters::MatterId("hidden".into())),
            Wait::Until(42),
        ];
        let can = |row: &Row| row.matter.startable && row.matter.open_sub_matters == 0;
        let before = Page::new(&book, &person, 41);
        assert_eq!(before.rows.len(), 2);
        assert!(before.rows.iter().all(|row| !can(row)));
        assert_eq!(before.rows[1].matter.path[0].id, "root");
        assert_eq!(before.rows[1].waits.len(), 1);
        let ready = Page::new(&book, &person, 42);
        assert!(!can(&ready.rows[0]));
        assert!(can(&ready.rows[1]));
        assert_eq!(party(&book, &person, &Party::Person(other)), "test-b");
    }

    #[test]
    fn times_use_local_minutes_and_dates() {
        assert_eq!(minute("23:59"), Some(1439));
        for bad in ["12:60", "24:00", "1:03", "-1:00", "08:00:30"] {
            assert_eq!(minute(bad), None);
        }
        assert_eq!(date(0, -60), "31.12.1969");
        assert_eq!(date(Millis::MAX, 1), "дата не указана");
    }
}
