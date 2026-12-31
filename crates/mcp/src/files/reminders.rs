//! Build suggestions from the caller's book, then claim before returning them.

use super::{Opened, SET_ASIDE_NOTICE};
use crate::book::{Book, Refusal};
use exmanager_core::Millis;
use exmanager_core::occasions::{AgentId, Decision, Standing};
use exmanager_core::people::PersonId;
use exmanager_core::say::{Contacts, Input, Say, Settings, what_to_say_now};
use matters_in_files::RecordedOccasion;
use serde_json::{Value, json};
use std::collections::BTreeMap;

const DAY: Millis = 86_400_000;

fn suggestions(
    book: &Book,
    person: &PersonId,
    records: Vec<RecordedOccasion>,
    now: Millis,
    settings: Settings,
) -> Vec<Say> {
    // Shared viewers can read a matter but do not speak on its watcher's behalf.
    let matters: Vec<_> = book
        .matters
        .iter()
        .filter(|matter| &matter.watcher == person)
        .cloned()
        .collect();
    let mut groups = book
        .directory
        .groups
        .iter()
        .filter(|group| group.within.is_none());
    let home = groups
        .next()
        .filter(|_| groups.next().is_none())
        .map(|group| &group.id);
    let mut sent_today = BTreeMap::new();
    let mut standings = BTreeMap::new();
    for record in records {
        if let Standing::Said { to, .. } = &record.standing
            && record.said_at.is_some_and(|at| {
                let offset = if to == person {
                    Millis::from(settings.offset_min) * 60_000
                } else {
                    0
                };
                at <= now
                    && at.saturating_add(offset).div_euclid(DAY)
                        == now.saturating_add(offset).div_euclid(DAY)
            })
        {
            *sent_today.entry(to.clone()).or_default() += 1;
        }
        standings.insert(record.occasion, record.standing);
    }
    what_to_say_now(&Input {
        matters: &matters,
        directory: &book.directory,
        home,
        standings: &standings,
        // Consent is not tracked by this tool, so outside letters always ask.
        contacts: &Contacts::default(),
        settings: &BTreeMap::from([(person.clone(), settings)]),
        sent_today: &sent_today,
        now,
    })
}

impl Opened<'_> {
    pub(crate) fn reminders(&mut self, agent: &AgentId, now: Millis) -> Result<Value, Refusal> {
        let store = self.occasion_store()?;
        let records = store.records().map_err(|_| {
            Refusal::Invalid("occasion records are unavailable; no reminder was claimed".into())
        })?;
        if records.set_aside.is_some() {
            self.warnings.push(SET_ASIDE_NOTICE.into());
        }
        let mut reminders = Vec::new();
        let rules = self.preferences()?.reminder_rules();
        for say in suggestions(&self.book, self.person, records.value, now, rules) {
            let claim = match store.claim(&say.occasion, agent, now) {
                Ok(claim) => claim,
                Err(_) if reminders.is_empty() => {
                    return Err(Refusal::Invalid(
                        "could not claim the reminder; try again".into(),
                    ));
                }
                Err(_) => {
                    self.warnings
                        .push("could not claim more reminders; try again".into());
                    break;
                }
            };
            if claim.set_aside.is_some() {
                self.warnings.push(SET_ASIDE_NOTICE.into());
            }
            if matches!(claim.value, Decision::Speak(_)) {
                reminders.push(json!({
                    "id": say.occasion.matter,
                    "reason": say.occasion.reason,
                    "to": say.to,
                    "kind": say.kind,
                    "confirm_by": say.confirm_by,
                    "due": say.due,
                }));
            }
        }
        Ok(json!({ "reminders": reminders }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use exmanager_core::matters::{Matter, MatterId, Party, State, Wait};
    use exmanager_core::occasions::Occasion;
    use exmanager_core::say::Kind;
    use std::collections::BTreeSet;

    #[test]
    fn only_the_watchers_matters_and_todays_said_records_count() {
        let now = DAY + DAY / 2;
        let anna = PersonId("invented-a".into());
        let boris = PersonId("invented-b".into());
        let own = Matter {
            id: MatterId("own".into()),
            title: "Invented own matter".into(),
            watcher: anna.clone(),
            viewers: BTreeSet::new(),
            doer: Party::Person(boris.clone()),
            needed_by: Party::Person(anna.clone()),
            waits_for: vec![Wait::AnswerFrom(boris.clone())],
            within: None,
            due: None,
            source: None,
            state: State::Open,
        };
        let shared = Matter {
            id: MatterId("shared".into()),
            watcher: boris.clone(),
            viewers: BTreeSet::from([anna.clone()]),
            due: Some(now),
            ..own.clone()
        };
        let book = Book {
            matters: vec![own.clone(), shared],
            ..Book::default()
        };
        let records = |at| {
            let said = |matter, reason, to, answer, said_at| RecordedOccasion {
                occasion: Occasion { matter, reason },
                standing: Standing::Said {
                    by: AgentId("invented-agent".into()),
                    to,
                    text: "Invented message".into(),
                    answer,
                },
                said_at,
            };
            let mut records = vec![said(
                own.id.clone(),
                "ask:1970-01-02".into(),
                boris.clone(),
                Some("Invented reply".into()),
                None,
            )];
            records.extend((0..5).map(|i| {
                said(
                    MatterId(format!("other-{i}")),
                    "due:1970-01-02".into(),
                    anna.clone(),
                    None,
                    Some(at),
                )
            }));
            records
        };
        let planned = suggestions(&book, &anna, records(now - DAY), now, Settings::default());
        assert_eq!(planned.len(), 1);
        assert_eq!(planned[0].kind, Kind::Answered);
        assert_eq!(planned[0].occasion.matter, own.id);
        assert!(suggestions(&book, &anna, records(now), now, Settings::default()).is_empty());
    }
}
