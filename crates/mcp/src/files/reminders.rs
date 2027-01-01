//! Build suggestions from the caller's book, then claim before returning them.

use super::{Opened, SET_ASIDE_NOTICE, plan};
use crate::book::{self, Book, Change, Edit, Refusal};
use exmanager_core::Millis;
use exmanager_core::matters::State;
use exmanager_core::occasions::{AgentId, Decision, Standing};
use exmanager_core::people::PersonId;
use exmanager_core::say::{Contacts, Input, Kind, Say, Settings, what_to_say_now};
use matters_in_files::RecordedOccasion;
use matters_in_files::batch::{Replacement, read_json};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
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

// Preview only the promise itself, never its source, project path or other parties.
fn outside_draft(
    matter: &exmanager_core::matters::Matter,
    say: &Say,
    now: Millis,
) -> Option<Value> {
    (say.kind == Kind::Ask && say.due.is_some_and(|due| due < now)).then(|| {
        json!({
            "id": say.occasion.matter, "reason": say.occasion.reason, "to": say.to,
            "confirm_by": say.confirm_by, "due": say.due,
            "text": format!(
                "Здравствуйте! Напоминаю о нашей договорённости: «{}». Срок уже прошёл. Подскажите, пожалуйста, когда можно ожидать результат? Спасибо!",
                matter.title
            ),
        })
    })
}

// The standing itself is the durable in-app message. There is no separate
// delivery write that could succeed while recording the send fails.
fn inbox(book: &Book, person: &PersonId, records: Vec<RecordedOccasion>) -> Value {
    let mut inbox: Vec<_> = records
        .into_iter()
        .filter_map(|record| {
            let Standing::Said {
                by,
                to,
                text,
                answer: None,
            } = record.standing
            else {
                return None;
            };
            let id = record.occasion.matter.0;
            if &to != person
                || !(record.occasion.reason.starts_with("due:")
                    || record.occasion.reason.starts_with("overdue:"))
                || crate::book::find_visible(book, person, &id).is_err()
            {
                return None;
            }
            Some((
                record.said_at,
                json!({
                    "id": id, "reason": record.occasion.reason, "agent": by,
                    "to": to, "text": text, "at": record.said_at,
                }),
            ))
        })
        .collect();
    inbox.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
    json!({ "reminders": inbox.into_iter().map(|(_, row)| row).collect::<Vec<_>>() })
}

fn reminder_marker(actor: &PersonId, tap: &str) -> Result<std::path::PathBuf, Refusal> {
    if tap.is_empty() || tap.len() > 160 {
        return Err(Refusal::Invalid("invalid reminder tap key".into()));
    }
    let digest = Sha256::digest(tap.as_bytes());
    Ok(plan::private(actor)
        .map_err(plan::refused)?
        .join(".history")
        .join(format!("telegram-tap-{digest:x}.json")))
}

impl Opened<'_> {
    pub(crate) fn close_from_reminder(
        &mut self,
        id: &str,
        expected: Option<&str>,
        change: Change,
        tap: &str,
    ) -> Result<Edit, Refusal> {
        let Some(expected) = expected.filter(|_| {
            change
                == (Change {
                    state: Some(State::Done),
                    ..Change::default()
                })
        }) else {
            return Err(Refusal::Invalid(
                "a reminder tap only closes with if_revision".into(),
            ));
        };
        let matter = book::find_visible(&self.book, self.person, id)?;
        if matter.watcher != *self.person {
            return Err(Refusal::NotAllowed(
                "only the watcher can close from a reminder".into(),
            ));
        }
        self.own_history()?;
        let file = reminder_marker(self.person, tap)?;
        let expected_receipt = json!([id, expected]);
        if let Some(prior) =
            read_json::<Value>(&self.files.root.join(&file)).map_err(plan::refused)?
        {
            if prior != expected_receipt {
                return Err(Refusal::Invalid(
                    "the tap was used with a different reminder".into(),
                ));
            }
            return Ok(Edit::default());
        }
        if matter.state != State::Open
            || self.revision(id)? != expected
            || !book::open_children(&self.book, self.person, &matter.id).is_empty()
        {
            return Ok(Edit::default());
        }
        let edit = book::change(&self.book, self.person, id, change)?;
        self.write_with_marker(
            &edit,
            Some(Replacement {
                file,
                before: None,
                after: Some(expected_receipt.to_string()),
            }),
        )?;
        Ok(edit)
    }

    pub(crate) fn reminder_inbox(&mut self) -> Result<Value, Refusal> {
        let records = self.reminder_records()?;
        Ok(inbox(&self.book, self.person, records))
    }

    fn reminder_records(&mut self) -> Result<Vec<RecordedOccasion>, Refusal> {
        let records = self.occasion_store()?.records().map_err(|_| {
            Refusal::Invalid("occasion records are unavailable; no reminder was claimed".into())
        })?;
        if records.set_aside.is_some() {
            self.warnings.push(SET_ASIDE_NOTICE.into());
        }
        Ok(records.value)
    }

    pub(crate) fn counterparty_drafts(
        &mut self,
        agent: &AgentId,
        now: Millis,
    ) -> Result<Value, Refusal> {
        let mut records = self.reminder_records()?;
        // A restarted sender can read back its own claim; everybody else's
        // live claims and all completed sends still suppress the draft.
        records.retain(|record| {
            !(record.occasion.reason.starts_with("ask:")
                && matches!(&record.standing, Standing::Claimed { by, .. } if by == agent))
        });
        let rules = self.preferences()?.reminder_rules();
        let mut drafts = vec![];
        for say in suggestions(&self.book, self.person, records, now, rules) {
            if say.confirm_by.as_ref() == Some(self.person) {
                let matter =
                    crate::book::find_visible(&self.book, self.person, &say.occasion.matter.0)?;
                drafts.extend(outside_draft(matter, &say, now));
            }
        }
        Ok(json!({"person": self.person, "drafts": drafts}))
    }

    pub(crate) fn reminders(
        &mut self,
        agent: &AgentId,
        now: Millis,
        post_to_inbox: bool,
    ) -> Result<Value, Refusal> {
        let store = self.occasion_store()?;
        let records = self.reminder_records()?;
        let mut reminders = Vec::new();
        let rules = self.preferences()?.reminder_rules();
        for say in suggestions(&self.book, self.person, records, now, rules) {
            if post_to_inbox
                && (&say.to != self.person
                    || say.confirm_by.is_some()
                    || !matches!(say.kind, Kind::DueToday | Kind::Overdue))
            {
                continue;
            }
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
                if post_to_inbox {
                    let matter =
                        crate::book::find_visible(&self.book, self.person, &say.occasion.matter.0)?;
                    let prefix = match say.kind {
                        Kind::Overdue => "Overdue",
                        _ => "Due today",
                    };
                    let text = format!("{prefix}: {}", matter.title);
                    if store
                        .said(&say.occasion, agent, &say.to, text, now)
                        .is_err()
                    {
                        let warning =
                            "could not post the reminder; try again after the claim expires";
                        if reminders.is_empty() {
                            return Err(Refusal::Invalid(warning.into()));
                        }
                        self.warnings.push(warning.into());
                        break;
                    }
                }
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
        Ok(if post_to_inbox {
            json!({ "posted": reminders })
        } else {
            json!({ "reminders": reminders })
        })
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
    fn a_draft_needs_a_past_deadline_and_only_mentions_the_promise() {
        let matter = crate::book::tests::matter("invented", "invented-owner", None);
        let mut say = Say {
            occasion: Occasion {
                matter: matter.id.clone(),
                reason: "ask:1970-01-01".into(),
            },
            to: PersonId("invented-outsider".into()),
            kind: Kind::Ask,
            confirm_by: Some(matter.watcher.clone()),
            due: Some(5),
        };
        assert!(outside_draft(&matter, &say, 5).is_none());
        let draft = outside_draft(&matter, &say, 6).unwrap();
        assert!(draft["text"].as_str().unwrap().contains(&matter.title));
        assert_eq!(draft["confirm_by"], "invented-owner");
        say.kind = Kind::Overdue;
        assert!(outside_draft(&matter, &say, 6).is_none());
    }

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
            herder: None,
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
        let record = |matter, answer| RecordedOccasion {
            occasion: Occasion {
                matter,
                reason: "due:1970-01-02".into(),
            },
            standing: Standing::Said {
                by: AgentId("invented-inner".into()),
                to: anna.clone(),
                text: "Invented due item".into(),
                answer,
            },
            said_at: Some(now),
        };
        let shown = inbox(
            &book,
            &anna,
            vec![
                record(own.id.clone(), None),
                record(own.id, Some("Acknowledged".into())),
                record(MatterId("hidden".into()), None),
            ],
        );
        assert_eq!(shown["reminders"].as_array().unwrap().len(), 1);
        assert_eq!(shown["reminders"][0]["id"], "own");
    }
}

#[cfg(test)]
mod tap_tests {
    use super::*;

    #[test]
    fn tap_marker_is_private_and_never_uses_provider_input_as_a_path() {
        let person = PersonId("invented-orbit".into());
        let marker = reminder_marker(&person, "../../invented").unwrap();
        assert_eq!(
            marker.parent().unwrap().to_str(),
            Some("private/invented-orbit/.history")
        );
        assert!(
            !marker
                .file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .contains("invented")
        );
        assert_ne!(marker, reminder_marker(&person, "other").unwrap());
        assert!(reminder_marker(&person, "").is_err());
    }
}
