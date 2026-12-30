//! What to say now: from matters, the directory, what was already said, the
//! time and the settings of each addressee, the list of occasions to write
//! about and to whom. No texts here: a model writes them later.

use crate::Millis;
use crate::matters::{Matter, MatterId, Party, State, Wait, is_external, may_see};
use crate::occasions::{Occasion, Standing, available};
use crate::people::{Directory, GroupId, PersonId};
use serde::Serialize;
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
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
    /// Our own group, if known. Without it, another doer is treated as outside.
    pub home: Option<&'a GroupId>,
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
            let outside = doer != watcher
                && input
                    .home
                    .is_none_or(|home| is_external(input.directory, matter, home, input.now));
            let asks_now = input.now >= due.saturating_sub(theirs.ask_before);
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
            let free = available(stored, input.now);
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
mod tests;
