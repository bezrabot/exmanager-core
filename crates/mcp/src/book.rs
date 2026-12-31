//! What the MCP tools may do to the matters of one person, as pure functions.
//! Every change is an [`Edit`]: the records before and after, so it can be
//! applied and taken back. A matter the caller may not see is refused exactly
//! like one that does not exist.

use exmanager_core::Millis;
use exmanager_core::matters::{Matter, MatterId, Party, State, Wait, may_see};
use exmanager_core::people::{Directory, PersonId};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Something found in a chat or a call that waits for the person's yes before
/// it becomes a matter. A find belongs to one person and only they see it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Find {
    pub id: String,
    pub person: PersonId,
    pub text: String,
    pub source: String,
    pub found_at: Millis,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meeting: Option<Box<crate::meeting::Details>>,
    /// `None` while it waits, then the person's yes or no.
    pub answer: Option<bool>,
}

impl matters_in_files::Record for Find {
    fn id(&self) -> &str {
        &self.id
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Book {
    pub directory: Directory,
    pub matters: Vec<Matter>,
    pub finds: Vec<Find>,
}

/// One change: every record as it was and as it becomes. `None` before means
/// a new record. Finds can also be taken back without making a matter.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Edit {
    pub matters: Vec<(Option<Matter>, Matter)>,
    pub finds: Vec<FindChange>,
    /// Said to the caller along with the result.
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FindChange {
    New(Find),
    Answered { before: Find, after: Find },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// Missing or hidden: the two look the same on purpose.
    NotFound(String),
    NotAllowed(String),
    Invalid(String),
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refusal::NotFound(_) => f.write_str("no matter or find with this id"),
            Refusal::NotAllowed(why) | Refusal::Invalid(why) => f.write_str(why),
        }
    }
}

pub fn find_visible<'a>(
    book: &'a Book,
    caller: &PersonId,
    id: &str,
) -> Result<&'a Matter, Refusal> {
    book.matters
        .iter()
        .find(|matter| matter.id.0 == id && may_see(matter, caller))
        .ok_or_else(|| Refusal::NotFound(id.to_owned()))
}

/// Who holds the work of a matter, seen from one person. The one who needs it
/// does it themselves unless somebody else took it or was handed it: that
/// state is free to take, a matter another person does is not.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Holding {
    /// The caller does it.
    Mine,
    /// Another named person does it.
    Theirs(PersonId),
    /// Nobody else holds it, so the caller may take it.
    Free,
}

pub fn holding(matter: &Matter, caller: &PersonId) -> Holding {
    match &matter.doer {
        Party::Person(who) if who == caller => Holding::Mine,
        Party::Person(who) => {
            if matches!(&matter.needed_by, Party::Person(needed) if needed == who) {
                Holding::Free
            } else {
                Holding::Theirs(who.clone())
            }
        }
        Party::Group(_) => Holding::Free,
    }
}

fn held_by(matter: &Matter) -> String {
    match &matter.doer {
        Party::Person(who) => format!("{} holds this matter", who.0),
        Party::Group(id) => format!("group {} does this matter", id.0),
    }
}

/// One action on who does a matter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Take {
    /// The caller becomes the doer.
    Hold,
    /// The caller gives the work back to whoever needs it.
    Release,
    /// The watcher gives the work to one person who sees the matter.
    HandTo(PersonId),
}

/// A person who sees the matter takes it, releases what they hold, or, as the
/// watcher, hands it on. Holding nothing changes, so a repeated call is safe.
pub fn take(book: &Book, caller: &PersonId, id: &str, action: Take) -> Result<Edit, Refusal> {
    let before = find_visible(book, caller, id)?;
    let mut after = before.clone();
    match action {
        Take::Hold => match holding(before, caller) {
            Holding::Theirs(_) => return Err(Refusal::NotAllowed(held_by(before))),
            _ => after.doer = Party::Person(caller.clone()),
        },
        Take::Release => {
            if holding(before, caller) != Holding::Mine {
                return Err(Refusal::NotAllowed(held_by(before)));
            }
            after.doer = before.needed_by.clone();
        }
        Take::HandTo(person) => {
            if before.watcher != *caller {
                return Err(Refusal::NotAllowed(
                    "only the watcher of a matter hands it on".into(),
                ));
            }
            if !may_see(before, &person) {
                return Err(Refusal::NotAllowed(format!(
                    "{} does not see this matter; share it first?",
                    person.0
                )));
            }
            after.doer = Party::Person(person);
        }
    }
    if after == *before {
        return Ok(Edit::default());
    }
    Ok(Edit {
        matters: vec![(Some(before.clone()), after)],
        ..Edit::default()
    })
}

/// A new matter as the caller describes it. Empty parties mean the caller.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NewMatter {
    pub title: String,
    pub within: Option<String>,
    pub due: Option<Millis>,
    pub doer: Option<Party>,
    pub needed_by: Option<Party>,
    pub source: Option<String>,
    pub waits_for: Vec<Wait>,
}

fn validate_waits(book: &Book, caller: &PersonId, waits: &[Wait]) -> Result<(), Refusal> {
    for wait in waits {
        if let Wait::Matter(id) = wait {
            find_visible(book, caller, &id.0)?;
        }
    }
    Ok(())
}

fn non_empty(title: &str) -> Result<String, Refusal> {
    let title = title.trim();
    if title.is_empty() {
        return Err(Refusal::Invalid("a matter needs a title".into()));
    }
    Ok(title.to_owned())
}

fn fresh(caller: &PersonId, id: String, title: String, within: Option<MatterId>) -> Matter {
    Matter {
        id: MatterId(id),
        title,
        within,
        waits_for: vec![],
        doer: Party::Person(caller.clone()),
        needed_by: Party::Person(caller.clone()),
        watcher: caller.clone(),
        viewers: BTreeSet::new(),
        due: None,
        source: None,
        state: State::Open,
        herder: None,
    }
}

/// A new matter is private to the caller until they share it.
pub fn add(book: &Book, caller: &PersonId, id: String, new: NewMatter) -> Result<Edit, Refusal> {
    let within = match &new.within {
        Some(within) => Some(find_visible(book, caller, within)?.id.clone()),
        None => None,
    };
    let mut matter = fresh(caller, id, non_empty(&new.title)?, within);
    matter.due = new.due;
    matter.source = new.source;
    validate_waits(book, caller, &new.waits_for)?;
    matter.waits_for = new.waits_for;
    if let Some(doer) = new.doer {
        matter.doer = doer;
    }
    if let Some(needed_by) = new.needed_by {
        matter.needed_by = needed_by;
    }
    Ok(Edit {
        matters: vec![(None, matter)],
        ..Edit::default()
    })
}

/// What to change in one matter; absent fields stay.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Change {
    pub title: Option<String>,
    pub due: Option<Option<Millis>>,
    pub state: Option<State>,
    /// Move: `Some(None)` makes it a top matter.
    pub within: Option<Option<String>>,
    pub share_with: Vec<PersonId>,
    pub unshare: Vec<PersonId>,
    pub waits_for: Option<Vec<Wait>>,
}

pub(crate) fn open_children<'a>(
    book: &'a Book,
    caller: &PersonId,
    id: &MatterId,
) -> Vec<&'a Matter> {
    book.matters
        .iter()
        .filter(|m| m.within.as_ref() == Some(id) && m.state == State::Open && may_see(m, caller))
        .collect()
}

/// Whether `candidate` lies inside `matter` at any depth or is the matter.
fn inside(book: &Book, candidate: &MatterId, matter: &MatterId) -> bool {
    let mut seen = BTreeSet::new();
    let mut next = Some(candidate);
    while let Some(id) = next.filter(|id| seen.insert(*id)) {
        if id == matter {
            return true;
        }
        next = book
            .matters
            .iter()
            .find(|m| m.id == *id)
            .and_then(|m| m.within.as_ref());
    }
    false
}

pub fn change(book: &Book, caller: &PersonId, id: &str, change: Change) -> Result<Edit, Refusal> {
    let before = find_visible(book, caller, id)?;
    let mut after = before.clone();
    let mut warnings = Vec::new();
    if let Some(title) = &change.title {
        after.title = non_empty(title)?;
    }
    if let Some(due) = change.due {
        after.due = due;
    }
    if let Some(within) = &change.within {
        after.within = match within {
            None => None,
            Some(target) => {
                let target = find_visible(book, caller, target)?.id.clone();
                if inside(book, &target, &before.id) {
                    return Err(Refusal::Invalid(
                        "a matter cannot move into itself or its own sub-matter".into(),
                    ));
                }
                Some(target)
            }
        };
    }
    if !change.share_with.is_empty() || !change.unshare.is_empty() {
        if before.watcher != *caller {
            return Err(Refusal::NotAllowed(
                "only the watcher of a matter shares it".into(),
            ));
        }
        if before.herder.is_some() && !change.share_with.is_empty() {
            return Err(Refusal::NotAllowed(
                "a matter with private Herder work cannot be shared".into(),
            ));
        }
        after.viewers.extend(change.share_with.iter().cloned());
        for person in &change.unshare {
            after.viewers.remove(person);
        }
        after.viewers.remove(caller);
    }
    if let Some(waits_for) = change.waits_for {
        validate_waits(book, caller, &waits_for)?;
        after.waits_for = waits_for;
    }
    if let Some(state) = change.state {
        let open = open_children(book, caller, &before.id);
        if state != State::Open && !open.is_empty() {
            let titles: Vec<&str> = open.iter().map(|m| m.title.as_str()).collect();
            warnings.push(format!(
                "closed with open sub-matters: {}",
                titles.join("; ")
            ));
        }
        after.state = state;
    }
    Ok(Edit {
        matters: vec![(Some(before.clone()), after)],
        warnings,
        ..Edit::default()
    })
}

/// Split a matter into steps that lie within it. Each step is new and private
/// to the caller, like every new record.
pub fn split(
    book: &Book,
    caller: &PersonId,
    id: &str,
    steps: Vec<(String, String)>,
) -> Result<Edit, Refusal> {
    let parent = find_visible(book, caller, id)?;
    if steps.is_empty() {
        return Err(Refusal::Invalid("name at least one step".into()));
    }
    let matters = steps
        .into_iter()
        .map(|(new_id, title)| {
            let mut step = fresh(caller, new_id, non_empty(&title)?, Some(parent.id.clone()));
            step.source.clone_from(&parent.source);
            Ok((None, step))
        })
        .collect::<Result<_, Refusal>>()?;
    Ok(Edit {
        matters,
        ..Edit::default()
    })
}

/// The finds that wait for the caller's yes, oldest first.
pub fn waiting_finds<'a>(book: &'a Book, caller: &PersonId) -> Vec<&'a Find> {
    let mut finds: Vec<&Find> = book
        .finds
        .iter()
        .filter(|find| find.person == *caller && find.answer.is_none())
        .collect();
    finds.sort_by_key(|find| find.found_at);
    finds
}

/// The person's answer to a find. Yes makes a private matter from it. The same
/// answer again changes nothing, so a repeated call is safe.
pub fn answer_find(
    book: &Book,
    caller: &PersonId,
    find_id: &str,
    yes: bool,
    new_id: String,
) -> Result<Edit, Refusal> {
    let before = book
        .finds
        .iter()
        .find(|find| find.id == find_id && find.person == *caller)
        .ok_or_else(|| Refusal::NotFound(find_id.to_owned()))?;
    match before.answer {
        Some(answer) if answer == yes => return Ok(Edit::default()),
        Some(_) => return Err(Refusal::Invalid("this find was already answered".into())),
        None => {}
    }
    let mut after = before.clone();
    after.answer = Some(yes);
    let mut edit = Edit {
        finds: vec![FindChange::Answered {
            before: before.clone(),
            after,
        }],
        ..Edit::default()
    };
    if yes {
        let mut matter = fresh(caller, new_id, non_empty(&before.text)?, None);
        matter.source = Some(before.source.clone());
        if let Some(details) = &before.meeting {
            crate::meeting::apply_details(book, caller, details, &mut matter, &mut edit.warnings);
        }
        edit.matters.push((None, matter));
    }
    Ok(edit)
}

pub fn apply(book: &mut Book, edit: &Edit) {
    for (before, after) in &edit.matters {
        match before
            .as_ref()
            .and_then(|_| book.matters.iter_mut().find(|m| m.id == after.id))
        {
            Some(slot) => *slot = after.clone(),
            None => book.matters.push(after.clone()),
        }
    }
    for change in &edit.finds {
        match change {
            FindChange::New(find) => book.finds.push(find.clone()),
            FindChange::Answered { after, .. } => {
                if let Some(slot) = book.finds.iter_mut().find(|find| find.id == after.id) {
                    *slot = after.clone();
                }
            }
        }
    }
}

#[cfg(test)]
/// The way back from an edit, if nobody changed its records since. A matter
/// that was new is closed as dropped rather than deleted, so nothing is lost.
pub fn undo(book: &Book, edit: &Edit) -> Result<Edit, Refusal> {
    let changed_since = || Refusal::Invalid("changed since by someone else; not undone".into());
    let mut back = Edit::default();
    for (before, after) in &edit.matters {
        let now = book.matters.iter().find(|m| m.id == after.id);
        if now != Some(after) {
            return Err(changed_since());
        }
        let restored = before.clone().unwrap_or_else(|| Matter {
            state: State::Dropped,
            ..after.clone()
        });
        back.matters.push((Some(after.clone()), restored));
    }
    for change in &edit.finds {
        let FindChange::Answered { before, after } = change else {
            return Err(Refusal::Invalid(
                "use the file journal to take back a new find".into(),
            ));
        };
        if !book.finds.contains(after) {
            return Err(changed_since());
        }
        back.finds.push(FindChange::Answered {
            before: after.clone(),
            after: before.clone(),
        });
    }
    Ok(back)
}

#[cfg(test)]
#[path = "book_tests.rs"]
pub(crate) mod tests;
