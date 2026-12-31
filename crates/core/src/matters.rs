//! Matters: one kind of record for a project, a matter and a sub-matter of any
//! depth. A promise and an external matter are not stored, they follow from
//! who does it and who needs it.

use crate::Millis;
use crate::people::{Directory, GroupId, PersonId, role_in};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct MatterId(pub String);

/// Who does a matter or who needs it: a person or a whole group.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
pub enum Party {
    Person(PersonId),
    Group(GroupId),
}

/// What a matter waits for besides its own work.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum Wait {
    Matter(MatterId),
    Until(Millis),
    AnswerFrom(PersonId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Open,
    Done,
    Dropped,
}

/// The last read-back of a shared item in the watcher's own Herder topic.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HerderWork {
    pub link: String,
    pub topic: String,
    pub item: String,
    pub state: WorkState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proof: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkState {
    Open,
    Active,
    Blocked,
    Done,
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Matter {
    pub id: MatterId,
    /// The result, in the words of the person.
    pub title: String,
    /// The matter it lies in; none for a project or a single matter.
    pub within: Option<MatterId>,
    pub waits_for: Vec<Wait>,
    pub doer: Party,
    pub needed_by: Party,
    /// The one of ours who follows it and in whose name reminders go out.
    pub watcher: PersonId,
    /// Everybody else who may see it. Empty: private.
    pub viewers: BTreeSet<PersonId>,
    pub due: Option<Millis>,
    /// A link to the message or call it came from.
    pub source: Option<String>,
    pub state: State,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub herder: Option<HerderWork>,
}

/// Somebody does it for somebody else.
pub fn is_promise(matter: &Matter) -> bool {
    matter.doer != matter.needed_by
}

/// Whether somebody outside `home` does it.
pub fn is_external(directory: &Directory, matter: &Matter, home: &GroupId, now: Millis) -> bool {
    match &matter.doer {
        Party::Person(person) => role_in(directory, person, home, now).is_none(),
        Party::Group(group) => !crate::people::with_groups_above(directory, group).contains(&home),
    }
}

/// Whether `person` may see this one matter. The roles of an administrator are
/// left out on purpose: they open nobody's private matters. Seeing a
/// sub-matter does not open the matters above it.
pub fn may_see(matter: &Matter, person: &PersonId) -> bool {
    matter.watcher == *person || matter.viewers.contains(person)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::people::{Group, Membership, Role};

    fn person(id: &str) -> PersonId {
        PersonId(id.into())
    }

    fn matter(doer: Party, needed_by: Party) -> Matter {
        Matter {
            id: MatterId("act".into()),
            title: "Send the act".into(),
            within: Some(MatterId("handover".into())),
            waits_for: vec![],
            doer,
            needed_by,
            watcher: person("anna"),
            viewers: BTreeSet::new(),
            due: Some(100),
            source: None,
            state: State::Open,
            herder: None,
        }
    }

    fn directory() -> Directory {
        let group = |id: &str| Group {
            id: GroupId(id.into()),
            name: id.into(),
            within: None,
        };
        Directory {
            people: vec![],
            groups: vec![group("ours"), group("contractor")],
            memberships: ["anna", "boss"]
                .map(|id| Membership {
                    person: person(id),
                    group: GroupId("ours".into()),
                    role: if id == "boss" {
                        Role::Admin
                    } else {
                        Role::Member
                    },
                    since: 0,
                    until: None,
                })
                .to_vec(),
        }
    }

    #[test]
    fn a_matter_is_external_when_an_outsider_does_it() {
        let ours = GroupId("ours".into());
        let external = |doer| {
            let matter = matter(doer, Party::Group(ours.clone()));
            is_external(&directory(), &matter, &ours, 1)
        };
        assert!(external(Party::Person(person("peter"))));
        assert!(external(Party::Group(GroupId("contractor".into()))));
        assert!(!external(Party::Person(person("anna"))));
        assert!(!external(Party::Group(ours.clone())));
    }

    #[test]
    fn a_promise_is_what_one_does_for_another() {
        let anna = || Party::Person(person("anna"));
        assert!(is_promise(&matter(Party::Person(person("peter")), anna())));
        assert!(!is_promise(&matter(anna(), anna())));
    }

    #[test]
    fn a_matter_is_private_until_it_is_shared_even_for_an_admin() {
        let anna = Party::Person(person("anna"));
        let mut matter = matter(anna.clone(), anna);
        assert!(may_see(&matter, &person("anna")));
        assert!(!may_see(&matter, &person("boss")));
        matter.viewers.insert(person("boss"));
        assert!(may_see(&matter, &person("boss")));
    }
}
