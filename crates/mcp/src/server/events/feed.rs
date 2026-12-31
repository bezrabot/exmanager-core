//! Person-local, bounded replay. No matter text is stored in this feed.

use exmanager_core::Millis;
use exmanager_core::matters::{Matter, State, may_see};
use exmanager_core::people::PersonId;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeSet, VecDeque};

const DAY: Millis = 86_400_000;
const LIMIT: usize = 512;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Reason {
    NewMatter,
    DueToday,
    Answered,
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Key {
    pub id: String,
    pub reason: Reason,
    // Day of a deadline or occasion key of an answer; never sent.
    pub occurrence: String,
}

pub(super) fn snapshot(
    matters: &[Matter],
    person: &PersonId,
    answers: impl IntoIterator<Item = (String, String)>,
    now: Millis,
) -> BTreeSet<Key> {
    let mut keys = BTreeSet::new();
    for matter in matters.iter().filter(|m| may_see(m, person)) {
        keys.insert(Key {
            id: matter.id.0.clone(),
            reason: Reason::NewMatter,
            occurrence: String::new(),
        });
        if let Some(due) = matter.due
            && matter.state == State::Open
            && due.div_euclid(DAY) == now.div_euclid(DAY)
        {
            keys.insert(Key {
                id: matter.id.0.clone(),
                reason: Reason::DueToday,
                occurrence: due.div_euclid(DAY).to_string(),
            });
        }
    }
    for (id, occurrence) in answers {
        if keys.contains(&Key {
            id: id.clone(),
            reason: Reason::NewMatter,
            occurrence: String::new(),
        }) {
            keys.insert(Key {
                id,
                reason: Reason::Answered,
                occurrence,
            });
        }
    }
    keys
}

pub(super) struct Feed {
    epoch: String,
    current: BTreeSet<Key>,
    records: VecDeque<(u64, Millis, Key)>,
    head: u64,
    pub touched: Millis,
}

pub(super) struct Page {
    pub events: Vec<Value>,
    pub cursor: String,
    pub resume: String,
    pub truncated: bool,
    pub more: bool,
}

impl Feed {
    pub fn new(epoch: String, current: BTreeSet<Key>, now: Millis) -> Self {
        Self {
            epoch,
            current,
            records: VecDeque::new(),
            head: 0,
            touched: now,
        }
    }

    pub fn observe(&mut self, current: BTreeSet<Key>, now: Millis) {
        for key in current.difference(&self.current) {
            self.head += 1;
            self.records.push_back((self.head, now, key.clone()));
            if self.records.len() > LIMIT {
                self.records.pop_front();
            }
        }
        self.current = current;
        self.touched = now;
    }

    pub fn head(&self) -> String {
        format!("{}:{}", self.epoch, self.head)
    }

    pub fn page(
        &self,
        cursor: Option<&str>,
        max_age: Option<u64>,
        limit: usize,
        now: Millis,
    ) -> Page {
        let start = cursor
            .and_then(|s| s.split_once(':'))
            .filter(|(epoch, _)| *epoch == self.epoch)
            .and_then(|(_, n)| n.parse::<u64>().ok())
            .filter(|n| {
                *n <= self.head
                    && self
                        .records
                        .front()
                        .is_none_or(|(first, _, _)| *n >= first - 1)
            });
        let older =
            |at: Millis| max_age.is_some_and(|age| now.saturating_sub(at).max(0) as u64 > age);
        let reset = start.and_then(|start| {
            self.records
                .iter()
                .rev()
                .find(|(n, at, _)| *n > start && older(*at))
                .map(|(n, _, _)| *n)
        });
        let start = reset.or(start);
        let resume = start.map_or_else(|| self.head(), |n| format!("{}:{n}", self.epoch));
        let mut page = Page {
            events: Vec::new(),
            cursor: self.head(),
            resume,
            truncated: cursor.is_some() && start.is_none() || reset.is_some(),
            more: false,
        };
        if let Some(start) = start {
            for (n, at, key) in self
                .records
                .iter()
                .filter(|(n, at, key)| *n > start && self.current.contains(key) && !older(*at))
            {
                if page.events.len() >= limit {
                    page.more = true;
                    break;
                }
                let cursor = format!("{}:{n}", self.epoch);
                page.events.push(json!({
                    "eventId": cursor, "name": super::NAME, "timestamp": super::timestamp(*at),
                    "data": {"id": key.id, "reason": key.reason}, "cursor": cursor,
                }));
                page.cursor = cursor;
            }
            if !page.more {
                page.cursor = self.head();
            }
        }
        page
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use exmanager_core::matters::{MatterId, Party};

    #[test]
    fn only_visible_transitions_replay_and_unsharing_removes_pending_events() {
        let me = PersonId("test-a".into());
        let other = PersonId("test-b".into());
        let mut matter = Matter {
            id: MatterId("test-id".into()),
            title: "Not part of any event".into(),
            within: None,
            waits_for: vec![],
            doer: Party::Person(other.clone()),
            needed_by: Party::Person(other.clone()),
            watcher: other,
            viewers: BTreeSet::new(),
            due: Some(DAY),
            source: None,
            state: State::Open,
            herder: None,
        };
        let collect = |matter, now| {
            snapshot(
                &[matter],
                &me,
                [("test-id".into(), "test-answer".into())],
                now,
            )
        };
        let mut feed = Feed::new("one".into(), collect(matter.clone(), 0), 0);
        let start = feed.head();
        matter.viewers.insert(me.clone());
        feed.observe(collect(matter.clone(), 0), 0);
        let first = feed.page(Some(&start), None, 1, 0);
        assert!(first.more);
        assert_eq!(
            first.events[0]["data"],
            json!({"id":"test-id","reason":"new_matter"})
        );
        let rest = feed.page(Some(&first.cursor), None, 2, 0);
        assert_eq!(rest.events[0]["data"]["reason"], "answered");
        feed.observe(collect(matter.clone(), DAY), DAY);
        assert_eq!(
            feed.page(Some(&rest.cursor), None, 2, DAY).events[0]["data"]["reason"],
            "due_today"
        );
        assert!(feed.page(Some(&start), Some(0), 8, DAY).truncated);
        assert!(feed.page(Some("another:0"), None, 8, DAY).truncated);
        assert!(feed.page(None, None, 8, DAY).events.is_empty());
        matter.viewers.clear();
        feed.observe(collect(matter, DAY), DAY);
        assert!(feed.page(Some(&start), None, 8, DAY).events.is_empty());
    }
}
