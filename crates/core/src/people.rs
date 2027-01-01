//! People and groups. "Employee", "counterparty" and "administrator" are not
//! stored on a person: they follow from memberships on a given day, so nobody
//! is entered twice when their role changes.

use crate::Millis;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct PersonId(pub String);

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct GroupId(pub String);

/// Where a person is reached. One person has many.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Address {
    /// `telegram`, `mail`, `phone`, ...
    pub channel: String,
    pub value: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Person {
    pub id: PersonId,
    pub name: String,
    pub addresses: Vec<Address>,
}

/// A firm, a department, a team or two people with shared matters.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Group {
    pub id: GroupId,
    pub name: String,
    pub within: Option<GroupId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Member,
    Manager,
    Admin,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Membership {
    pub person: PersonId,
    pub group: GroupId,
    pub role: Role,
    pub since: Millis,
    /// The first moment it no longer holds.
    pub until: Option<Millis>,
}

/// People, groups and who belongs where.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Directory {
    pub people: Vec<Person>,
    pub groups: Vec<Group>,
    pub memberships: Vec<Membership>,
}

/// The group and every group it lies in, the nearest first. A circle or an
/// unknown group ends the walk: a mistake in the data must not stop the work.
pub fn with_groups_above<'a>(directory: &'a Directory, group: &'a GroupId) -> Vec<&'a GroupId> {
    let mut seen = BTreeSet::new();
    let mut path = Vec::new();
    let mut next = Some(group);
    while let Some(id) = next.filter(|id| seen.insert(*id)) {
        path.push(id);
        next = directory
            .groups
            .iter()
            .find(|group| group.id == *id)
            .and_then(|group| group.within.as_ref());
    }
    path
}

impl Membership {
    pub fn holds(&self, now: Millis) -> bool {
        self.since <= now && self.until.is_none_or(|until| now < until)
    }
}

/// The role a person has in `home`, or `None` for somebody from outside.
/// Members of a group inside `home` belong to `home` as well; an admin of a
/// group is an admin of everything inside it, but not of what lies above.
pub fn role_in(
    directory: &Directory,
    person: &PersonId,
    home: &GroupId,
    now: Millis,
) -> Option<Role> {
    let above = with_groups_above(directory, home);
    directory
        .memberships
        .iter()
        .filter(|membership| membership.person == *person && membership.holds(now))
        .filter_map(|membership| {
            if membership.role != Role::Member && above.contains(&&membership.group) {
                return Some(membership.role);
            }
            with_groups_above(directory, &membership.group)
                .contains(&home)
                .then_some(Role::Member)
        })
        .max()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn group(id: &str, within: Option<&str>) -> Group {
        Group {
            id: GroupId(id.into()),
            name: id.into(),
            within: within.map(|id| GroupId(id.into())),
        }
    }

    fn joined(person: &str, group: &str, role: Role) -> Membership {
        Membership {
            person: PersonId(person.into()),
            group: GroupId(group.into()),
            role,
            since: 10,
            until: None,
        }
    }

    fn firm() -> Directory {
        Directory {
            people: vec![],
            groups: vec![group("firm", None), group("sales", Some("firm"))],
            memberships: vec![
                joined("anna", "sales", Role::Admin),
                joined("boss", "firm", Role::Admin),
                joined("ivan", "firm", Role::Member),
            ],
        }
    }

    fn role(directory: &Directory, person: &str, home: &str, now: Millis) -> Option<Role> {
        role_in(
            directory,
            &PersonId(person.into()),
            &GroupId(home.into()),
            now,
        )
    }

    #[test]
    fn a_counterparty_is_whoever_is_in_no_group_of_ours() {
        assert_eq!(role(&firm(), "peter", "firm", 20), None);
        assert_eq!(role(&firm(), "ivan", "firm", 20), Some(Role::Member));
    }

    #[test]
    fn an_admin_rules_what_is_inside_but_not_what_is_above() {
        assert_eq!(role(&firm(), "boss", "sales", 20), Some(Role::Admin));
        assert_eq!(role(&firm(), "anna", "sales", 20), Some(Role::Admin));
        assert_eq!(role(&firm(), "anna", "firm", 20), Some(Role::Member));
        assert_eq!(role(&firm(), "ivan", "sales", 20), None);
    }

    #[test]
    fn a_manager_leads_their_subtree_not_siblings_or_parents() {
        let mut directory = firm();
        directory.groups.push(group("local", Some("sales")));
        directory.groups.push(group("support", Some("firm")));
        let mut lead = joined("lead", "sales", Role::Manager);
        lead.until = Some(30);
        directory.memberships.push(lead);
        assert_eq!(role(&directory, "lead", "local", 9), None);
        assert_eq!(role(&directory, "lead", "local", 20), Some(Role::Manager));
        assert_eq!(role(&directory, "lead", "sales", 20), Some(Role::Manager));
        assert_eq!(role(&directory, "lead", "firm", 20), Some(Role::Member));
        assert_eq!(role(&directory, "lead", "support", 20), None);
        assert_eq!(role(&directory, "lead", "sales", 30), None);
    }

    #[test]
    fn who_left_is_outside_again_without_a_new_record() {
        let mut directory = firm();
        directory.memberships[2].until = Some(30);
        assert_eq!(role(&directory, "ivan", "firm", 5), None);
        assert_eq!(role(&directory, "ivan", "firm", 29), Some(Role::Member));
        assert_eq!(role(&directory, "ivan", "firm", 30), None);
    }

    #[test]
    fn groups_in_a_circle_do_not_hang() {
        let directory = Directory {
            groups: vec![group("a", Some("b")), group("b", Some("a"))],
            ..Directory::default()
        };
        let start = GroupId("a".into());
        assert_eq!(with_groups_above(&directory, &start).len(), 2);
    }
}
