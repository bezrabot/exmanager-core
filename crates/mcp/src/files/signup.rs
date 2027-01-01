//! An operator may delegate first sign-in for an empty, prepared vault only.

use super::{Files, Matter, Store, may_see, private, read_json};
use exmanager_core::people::PersonId;
use std::fs;
use std::path::Path;

impl Files {
    pub(crate) fn approved_signups(&self) -> Vec<PersonId> {
        read_json(&self.root.join("directory/web-onboarding.json"))
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    pub(crate) fn firm_signup_approved(&self, person: &PersonId) -> bool {
        self.approved_signups().contains(person) && self.clean_signup(person)
    }

    pub(crate) fn clean_signup(&self, person: &PersonId) -> bool {
        self.empty_signup_vault(person) && self.no_shared_access(person)
    }

    fn no_shared_access(&self, person: &PersonId) -> bool {
        Store::<Matter>::new(self.root.join("shared"))
            .scan()
            .is_ok_and(|load| {
                load.issues.is_empty()
                    && load
                        .records
                        .iter()
                        .all(|record| !may_see(&record.document().record, person))
            })
    }

    fn empty_signup_vault(&self, person: &PersonId) -> bool {
        let Ok(path) = private(person) else {
            return false;
        };
        let vault = self.root.join(path);
        fn directory(path: &Path) -> bool {
            fs::symlink_metadata(path).is_ok_and(|entry| entry.is_dir())
        }
        if !directory(&vault) {
            return false;
        }
        // Do not open personal records or admit missing/closed mounts. Even a
        // vault with no live matters may contain private history or settings.
        fs::read_dir(&vault).is_ok_and(|mut entries| {
            entries.all(|entry| {
                entry.is_ok_and(|entry| {
                    entry.file_name() == "matters" || entry.file_name() == "finds"
                })
            })
        }) && ["matters", "finds"].into_iter().all(|leaf| {
            let folder = vault.join(leaf);
            directory(&folder) && fs::read_dir(folder).is_ok_and(|mut items| items.next().is_none())
        })
    }
}
