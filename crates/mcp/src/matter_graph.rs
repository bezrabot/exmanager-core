//! Project only the caller's visible matters into the shared link graph.

use exmanager_core::matters::{Matter, State, Wait};
use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};
use work_graph::{Link, Lookup, Tree};

pub(crate) struct MatterGraph<'a> {
    matters: Vec<&'a Matter>,
    index: BTreeMap<&'a str, usize>,
    links: Vec<Link>,
    children: Vec<Vec<usize>>,
    circles: OnceCell<BTreeSet<String>>,
    open_wait_circles: OnceCell<BTreeSet<String>>,
}

impl<'a> MatterGraph<'a> {
    pub(crate) fn new(matters: impl Iterator<Item = &'a Matter>) -> Self {
        let matters: Vec<_> = matters.collect();
        // Keep ExManager's exact IDs. Work-graph normalizes keys, so give it
        // internal numeric keys that cannot alias distinct visible matters.
        let index: BTreeMap<_, _> = matters
            .iter()
            .enumerate()
            .map(|(i, m)| (m.id.0.as_str(), i))
            .collect();
        let mut children = vec![Vec::new(); matters.len()];
        let links = matters
            .iter()
            .enumerate()
            .map(|(i, m)| {
                let parent = m.within.as_ref().and_then(|id| index.get(id.0.as_str()));
                if let Some(&parent) = parent {
                    children[parent].push(i);
                }
                Link {
                    id: i.to_string(),
                    parent: parent.map(usize::to_string),
                    after: m
                        .waits_for
                        .iter()
                        .filter_map(|wait| match wait {
                            Wait::Matter(id) => index.get(id.0.as_str()).map(usize::to_string),
                            _ => None,
                        })
                        .collect(),
                    closed: m.state != State::Open,
                }
            })
            .collect();
        Self {
            matters,
            index,
            links,
            children,
            circles: OnceCell::new(),
            open_wait_circles: OnceCell::new(),
        }
    }

    pub(crate) fn matters(&self) -> &[&'a Matter] {
        &self.matters
    }

    pub(crate) fn matter(&self, id: &str) -> Option<&'a Matter> {
        self.index.get(id).map(|&i| self.matters[i])
    }

    fn link(&self, id: &str) -> Option<&Link> {
        self.index.get(id).map(|&i| &self.links[i])
    }

    fn linked_matter(&self, link: &Link) -> &'a Matter {
        self.matters[link.id.parse::<usize>().expect("internal graph index")]
    }

    pub(crate) fn path(&self, id: &str) -> Vec<&'a Matter> {
        self.link(id).map_or_else(Vec::new, |link| {
            work_graph::path(self, link)
                .into_iter()
                .map(|step| self.linked_matter(step))
                .collect()
        })
    }

    pub(crate) fn children_of(&self, id: &str) -> Vec<&'a Matter> {
        self.link(id).map_or_else(Vec::new, |link| {
            work_graph::children(self, &link.id)
                .into_iter()
                .map(|child| self.linked_matter(child))
                .collect()
        })
    }

    pub(crate) fn prerequisites(&self, id: &str) -> impl Iterator<Item = &'a Matter> {
        self.link(id)
            .into_iter()
            .flat_map(|link| &link.after)
            .filter_map(|key| self.get(key))
            .map(|link| self.linked_matter(link))
    }

    pub(crate) fn can_move_into(&self, id: &str, parent: &str) -> bool {
        let (Some(link), Some(parent)) = (self.link(id), self.link(parent)) else {
            return false;
        };
        if link.id == parent.id {
            return false;
        }
        let mut moved = Link::new(link.id.clone());
        moved.parent = Some(parent.id.clone());
        work_graph::parent_of(self, &moved).is_some()
    }

    pub(crate) fn has_open_prerequisite(&self, id: &str) -> bool {
        let Some(link) = self.link(id).filter(|link| !link.after.is_empty()) else {
            return false;
        };
        // Herder ignores cyclic waits. ExManager keeps open cycles blocked
        // until someone closes a prerequisite or removes a link.
        !work_graph::unmet(self, link).is_empty()
            || self.in_cycle(link) && self.in_open_wait_cycle(link)
    }

    fn in_open_wait_cycle(&self, link: &Link) -> bool {
        self.open_wait_circles
            .get_or_init(|| {
                let open_waits: Vec<_> = self
                    .links
                    .iter()
                    .filter(|link| !link.closed)
                    .map(|link| Link {
                        parent: None,
                        ..link.clone()
                    })
                    .collect();
                work_graph::circles(&open_waits)
            })
            .contains(&link.id)
    }

    fn in_cycle(&self, link: &Link) -> bool {
        self.circles
            .get_or_init(|| work_graph::circles(&self.links))
            .contains(&link.id)
    }

    pub(crate) fn warnings(&self, id: &str) -> impl Iterator<Item = String> {
        self.link(id)
            .filter(|link| (link.parent.is_some() || !link.after.is_empty()) && self.in_cycle(link))
            .into_iter()
            .flat_map(move |link| {
                [
                    (
                        "Parent",
                        self.cycle_chain(link, |link| link.parent.as_slice()),
                    ),
                    ("Wait", self.cycle_chain(link, |link| &link.after)),
                ]
            })
            .filter_map(|(relation, chain)| {
                chain.map(|chain| {
                    format!("{relation} cycle: {chain}. Which link should be removed?")
                })
            })
    }

    /// The shared crate determines cycle membership. Recover a chain only to
    /// show the person which links they can remove, not to decide readiness.
    fn cycle_chain(&self, root: &Link, targets: impl Fn(&Link) -> &[String]) -> Option<String> {
        let start = root.id.as_str();
        let name = |link: &Link| self.linked_matter(link).id.0.as_str();
        let mut pending = vec![root];
        let mut previous = BTreeMap::from([(start, root)]);
        while let Some(from) = pending.pop() {
            for target in targets(from) {
                if target == start {
                    let mut chain = vec![name(root)];
                    let mut step = from;
                    while step.id != start {
                        chain.push(name(step));
                        step = previous[step.id.as_str()];
                    }
                    chain.push(name(root));
                    chain.reverse();
                    return Some(chain.join(" -> "));
                }
                if let Some(next) = self.get(target)
                    && let Entry::Vacant(slot) = previous.entry(next.id.as_str())
                {
                    slot.insert(from);
                    pending.push(next);
                }
            }
        }
        None
    }
}

impl Lookup for MatterGraph<'_> {
    type Node = Link;

    fn get(&self, key: &str) -> Option<&Link> {
        self.links.get(key.parse::<usize>().ok()?)
    }
}

impl Tree for MatterGraph<'_> {
    fn child_candidates(&self, parent_key: &str) -> impl Iterator<Item = &Link> {
        parent_key
            .parse::<usize>()
            .ok()
            .and_then(|i| self.children.get(i))
            .into_iter()
            .flatten()
            .map(move |&i| &self.links[i])
    }
}
