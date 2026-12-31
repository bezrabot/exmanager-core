use super::visible;
use crate::book::Book;
use exmanager_core::matters::{Matter, Wait};
use exmanager_core::people::PersonId;
use std::collections::{btree_map::Entry, BTreeMap};

/// Show one actual loop from this matter, without following a hidden link.
pub(super) fn warning(book: &Book, caller: &PersonId, matter: &Matter) -> Option<String> {
    if !matter
        .waits_for
        .iter()
        .any(|wait| matches!(wait, Wait::Matter(_)))
    {
        return None;
    }
    let known: BTreeMap<_, _> = visible(book, caller).map(|m| (&m.id, m)).collect();
    let mut pending = vec![matter];
    let mut previous = BTreeMap::from([(&matter.id, &matter.id)]);
    while let Some(from) = pending.pop() {
        for wait in &from.waits_for {
            let Wait::Matter(target) = wait else { continue };
            if target == &matter.id {
                let mut path = vec![matter.id.0.as_str()];
                let mut step = &from.id;
                while step != &matter.id {
                    path.push(&step.0);
                    step = previous[step];
                }
                path.push(&matter.id.0);
                path.reverse();
                return Some(format!(
                    "Wait cycle: {}. Which link should be removed?",
                    path.join(" -> ")
                ));
            }
            if let Some(next) = known.get(target)
                && let Entry::Vacant(slot) = previous.entry(target)
            {
                slot.insert(&from.id);
                pending.push(next);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::book::tests::{matter, person, two_people};
    use exmanager_core::matters::MatterId;

    #[test]
    fn only_a_visible_cycle_is_shown_with_each_of_its_links() {
        let mut book = two_people();
        let link = |id: &str| Wait::Matter(MatterId(id.into()));
        book.matters[3].waits_for = vec![link("A-TOP"), link("a-top")];
        book.matters[0].waits_for = vec![link("a-sub")];
        book.matters[1].waits_for = vec![link("a-top"), link("shared")];
        book.matters.push(matter("A-TOP", "boris", None));
        let shared = &book.matters[3];
        assert_eq!(
            warning(&book, &person("anna"), shared).as_deref(),
            Some("Wait cycle: shared -> a-top -> a-sub -> shared. Which link should be removed?")
        );
        assert_eq!(warning(&book, &person("boris"), shared), None);

        book.matters[3].waits_for = vec![link("shared")];
        assert_eq!(
            warning(&book, &person("anna"), &book.matters[3]).as_deref(),
            Some("Wait cycle: shared -> shared. Which link should be removed?")
        );
    }
}
