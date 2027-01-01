//! Authorize first, then load just the caller's vault and the shared records.
//! The lock spans reading the snapshots, deciding, and publishing a batch.

mod plan;
pub(crate) mod preferences;
pub(crate) mod recordings;
mod reminders;
mod signup;

use crate::book::{self, Book, Change, Edit, Find, Refusal};
use crate::server::memory::{Candidate, Document};
use crate::views;
use exmanager_core::Millis;
use exmanager_core::matters::{Matter, may_see};
use exmanager_core::occasions::{AgentId, Decision, Occasion};
use exmanager_core::people::{Directory, Group, Person, PersonId};
use matters_in_files::batch::{
    Batch, Journal, Replacement, Revision, clear_staged, ensure_dir, read_json, write_json,
};
use matters_in_files::{Load, OccasionStore, Snapshot, Store, StoreError};
use plan::{affected, conflict, key, matter_folder, owner, plan, private, refused};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

#[derive(Clone)]
pub struct Files {
    root: PathBuf,
}

pub(crate) struct Opened<'a> {
    files: &'a Files,
    pub(crate) person: &'a PersonId,
    _lock: File,
    pub book: Book,
    pub warnings: Vec<String>,
    matters: Vec<Snapshot<Matter>>,
    finds: Vec<Snapshot<Find>>,
    history: Option<PathBuf>,
}

impl Files {
    /// Open the common folders. Never create or replace a person's vault:
    /// a missing folder may be the mount point of a closed encrypted vault.
    pub fn open(root: &Path) -> io::Result<Self> {
        let root = std::path::absolute(root)?;
        ensure_dir(&root).map_err(io::Error::other)?;
        let root = fs::canonicalize(root)?;
        for dir in [
            "private",
            "shared",
            "directory",
            "directory/people",
            "directory/groups",
        ] {
            ensure_dir(&root.join(dir)).map_err(io::Error::other)?;
        }
        match fs::symlink_metadata(root.join("shared/.history")) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
            Ok(_) => {
                return Err(io::Error::other(
                    "shared/.history is not an MCP journal; move it to authorized vaults before serving",
                ));
            }
        }
        Ok(Self { root })
    }

    fn history(&self, person: &PersonId) -> Result<PathBuf, Refusal> {
        let unavailable =
            || Refusal::Invalid("private folder is unavailable; open or provision it first".into());
        let vault = self.root.join(private(person).map_err(|_| unavailable())?);
        for path in [
            self.root.join("private"),
            vault.clone(),
            vault.join("matters"),
            vault.join("finds"),
        ] {
            if !fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_dir()) {
                return Err(unavailable());
            }
        }
        let history = vault.join(".history");
        ensure_dir(&history).map_err(|_| unavailable())?;
        Ok(history)
    }

    pub(crate) fn lock(&self) -> Result<File, Refusal> {
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.root.join(".mcp-lock"))
            .map_err(|_| Refusal::Invalid("data folder is unavailable".into()))?;
        lock.lock()
            .map_err(|_| Refusal::Invalid("data folder cannot be locked".into()))?;
        Ok(lock)
    }

    pub(crate) fn directory(&self) -> Directory {
        let directory = self.root.join("directory");
        Directory {
            people: directory_records::<Person>(&directory.join("people")),
            groups: directory_records::<Group>(&directory.join("groups")),
            memberships: read_json(&directory.join("memberships.json"))
                .ok()
                .flatten()
                .unwrap_or_default(),
        }
    }

    pub(crate) fn load<'a>(&'a self, person: &'a PersonId) -> Result<Opened<'a>, Refusal> {
        let lock = self.lock()?;
        let mut opened = Opened {
            files: self,
            person,
            _lock: lock,
            book: Book::default(),
            warnings: vec![],
            matters: vec![],
            finds: vec![],
            history: None,
        };
        opened.reload();
        Ok(opened)
    }
}

impl Opened<'_> {
    fn reload(&mut self) {
        let root = &self.files.root;
        let person = self.person;
        self.matters.clear();
        self.finds.clear();
        self.history = match self.files.history(person) {
            Ok(history) => {
                let journal = Journal::new(root, &history);
                if journal.recover().is_err() {
                    self.warnings.push("private history is unavailable".into());
                }
                let vault = history.parent().expect("history is in vault");
                let matters = private_load(
                    Store::<Matter>::new(vault.join("matters")).load(),
                    &mut self.warnings,
                );
                for snapshot in matters {
                    let matter = &snapshot.document().record;
                    if matter.watcher != *person {
                        continue;
                    }
                    if matter_folder(matter)
                        .is_ok_and(|path| root.join(path) == vault.join("matters"))
                    {
                        self.matters.push(snapshot);
                    } else {
                        self.warnings.push(format!(
                            "{} is in the wrong folder; use MCP to change sharing",
                            snapshot.path().display()
                        ));
                    }
                }
                self.finds = private_load(
                    Store::<Find>::new(vault.join("finds")).load(),
                    &mut self.warnings,
                );
                self.finds
                    .retain(|find| find.document().record.person == *person);
                Some(history)
            }
            Err(error) => {
                self.warnings.push(error.to_string());
                None
            }
        };
        // Do not report a shared decoding failure without reliable ownership.
        // Verified histories can attribute files MCP previously published.
        let shared = root.join("shared");
        let load_shared = if fs::symlink_metadata(&shared).is_ok_and(|metadata| metadata.is_dir()) {
            clear_staged(&shared).and_then(|()| Store::<Matter>::new(&shared).scan())
        } else {
            Err(StoreError::WrongFile(shared))
        };
        match load_shared {
            Ok(load) => {
                for issue in load.issues {
                    if self
                        .history
                        .as_ref()
                        .is_some_and(|history| previously_published(root, history, &issue.path))
                    {
                        self.warnings
                            .push(format!("{}: {}", issue.path.display(), issue.error));
                    }
                }
                for snapshot in load.records {
                    let matter = &snapshot.document().record;
                    if matter.viewers.is_empty() {
                        if matter.watcher == *person {
                            self.warnings.push(format!(
                                "{} is in the wrong folder; use MCP to change sharing",
                                snapshot.path().display()
                            ));
                        }
                    } else if may_see(matter, person) {
                        if self
                            .matters
                            .iter()
                            .any(|private| private.document().record.id == matter.id)
                        {
                            self.warnings.push("a matter has conflicting locations; reload after correcting its files".into());
                            self.matters
                                .retain(|private| private.document().record.id != matter.id);
                        } else {
                            self.matters.push(snapshot);
                        }
                    }
                }
            }
            Err(_) => self.warnings.push("shared folder is unavailable".into()),
        }
        self.book = Book {
            matters: self
                .matters
                .iter()
                .map(|s| s.document().record.clone())
                .collect(),
            finds: self
                .finds
                .iter()
                .map(|s| s.document().record.clone())
                .collect(),
            directory: self.files.directory(),
        };
    }

    pub(crate) fn memory_candidates(&self, now: Millis) -> BTreeMap<String, Candidate> {
        self.matters
            .iter()
            .filter_map(|snapshot| {
                let doc = snapshot.document();
                let matter = &doc.record;
                if !matter.viewers.is_empty()
                    || matter.watcher != *self.person
                    || !may_see(matter, self.person)
                {
                    return None;
                }
                Some((
                    matter.id.0.clone(),
                    Candidate {
                        path: snapshot.path().to_owned(),
                        exact_text: snapshot.text().to_owned(),
                        document: Document {
                            id: matter.id.0.clone(),
                            text: format!("{}\n{}", matter.title, doc.body),
                        },
                        view: views::view(&self.book, self.person, matter, now),
                    },
                ))
            })
            .collect()
    }

    pub(crate) fn revision(&self, id: &str) -> Result<String, Refusal> {
        self.matters
            .iter()
            .find(|snapshot| snapshot.document().record.id.0 == id)
            .map(|snapshot| format!("{:x}", Sha256::digest(snapshot.text().as_bytes())))
            .ok_or_else(|| Refusal::NotFound(id.to_owned()))
    }

    /// The person's own vault folder, once it is open.
    pub(crate) fn vault(&self) -> Result<&Path, Refusal> {
        self.own_history()
            .map(|history| history.parent().expect("history is in vault"))
    }

    fn own_history(&self) -> Result<&Path, Refusal> {
        self.history.as_deref().ok_or_else(|| {
            Refusal::Invalid("private folder is unavailable; open or provision it first".into())
        })
    }

    fn index(&self) -> Result<(PathBuf, Vec<PersonId>), Refusal> {
        let path = self.own_history()?.join("mcp-undo-index.json");
        let index = read_json(&path).map_err(refused)?.unwrap_or_default();
        Ok((path, index))
    }

    fn journal_for(&self, watcher: &PersonId) -> Result<PathBuf, Refusal> {
        if watcher == self.person {
            return Ok(self.own_history()?.to_owned());
        }
        self.files.history(watcher).map_err(|_| {
            Refusal::Invalid(
                "the watcher's history folder is unavailable; no change was written".into(),
            )
        })
    }

    pub(crate) fn change_matter(
        &mut self,
        id: &str,
        expected: Option<&str>,
        change: Change,
    ) -> Result<Edit, Refusal> {
        if let Some(expected) = expected
            && self.revision(id)? != expected
        {
            return Err(Refusal::Invalid(
                "Conflict: changed on disk; reload before writing".into(),
            ));
        }
        let edit = book::change(&self.book, self.person, id, change)?;
        self.write(&edit)?;
        Ok(edit)
    }

    pub(crate) fn write(&mut self, edit: &Edit) -> Result<(), Refusal> {
        self.write_with_marker(edit, None)
    }

    fn write_with_marker(
        &mut self,
        edit: &Edit,
        marker: Option<Replacement>,
    ) -> Result<(), Refusal> {
        if edit.matters.is_empty() && edit.finds.is_empty() {
            return Ok(());
        }
        let watcher = owner(self.person, edit)?;
        self.commit(watcher, |key| {
            let mut batch = plan(
                key,
                &self.files.root,
                self.person,
                edit,
                &self.matters,
                &self.finds,
            )?;
            // Undo changes the matter back, not the fact that the tap was used.
            batch.changes.extend(marker);
            Ok(batch)
        })?;
        book::apply(&mut self.book, edit);
        Ok(())
    }

    fn commit(
        &self,
        watcher: &PersonId,
        batch: impl FnOnce(String) -> Result<Batch, Refusal>,
    ) -> Result<(), Refusal> {
        let (index_path, mut index) = self.index()?;
        let destination = self.journal_for(watcher)?;
        let root = &self.files.root;
        let journal = Journal::new(root, &destination);
        // Recovery elsewhere can affect this snapshot, in which case exact
        // comparison in commit refuses it. Never report another vault's data.
        journal
            .recover()
            .map_err(|error| scoped(error, watcher == self.person))?;
        index.push(watcher.clone());
        let batch = batch(key(self.person, index.len()))?;
        let exists = index_path.exists();
        write_json(&index_path, &index, exists).map_err(refused)?;
        journal
            .commit(&batch)
            .map_err(|error| scoped(error, watcher == self.person))
    }

    // A set-aside forward edit or undo is a failed attempt, not an undo
    // barrier. The older batch still has to pass visibility and exact bytes.
    pub(crate) fn undo(&mut self) -> Result<Vec<String>, Refusal> {
        let (_, index) = self.index()?;
        for (offset, watcher) in index.iter().enumerate().rev() {
            let destination = self.journal_for(watcher)?;
            let journal = Journal::new(&self.files.root, &destination);
            let own = watcher == self.person;
            journal
                .recover()
                .map_err(|error| scoped(error, watcher == self.person))?;
            let revision = key(self.person, offset + 1);
            let undone = format!("{revision}-undo");
            if journal
                .revision(&undone)
                .map_err(|error| scoped(error, own))?
                .is_some()
            {
                continue;
            }
            let Some(Revision::Applied(batch)) = journal
                .revision(&revision)
                .map_err(|error| scoped(error, own))?
            else {
                continue; // never finished applying
            };
            let ids: Vec<_> = affected(&batch).map(str::to_owned).collect();
            if ids.iter().any(|id| {
                !book::find_visible(&self.book, self.person, id)
                    .is_ok_and(|matter| &matter.watcher == watcher)
            }) {
                return Err(conflict());
            }
            journal
                .commit(&Batch {
                    key: undone,
                    changes: batch.undo,
                    undo: vec![],
                })
                .map_err(|error| scoped(error, own))?;
            self.reload();
            return Ok(ids);
        }
        Err(Refusal::Invalid("nothing to undo".into()))
    }

    pub(crate) fn report_set_aside(&mut self) {
        if let Some(history) = &self.history {
            match Journal::new(&self.files.root, history).take_set_aside_notice() {
                Ok(true) => self.warnings.push(SET_ASIDE_NOTICE.into()),
                Ok(false) => {}
                Err(_) => self
                    .warnings
                    .push("could not check for new set-aside writes".into()),
            }
        }
    }

    /// Extract only answered occasion keys for currently visible matters.
    pub(crate) fn answered_occasions(&self) -> Vec<(String, String)> {
        use exmanager_core::occasions::Standing;
        use std::collections::{BTreeMap, BTreeSet};
        let mut owners: BTreeMap<_, BTreeSet<_>> = BTreeMap::new();
        for matter in self.book.matters.iter().filter(|m| may_see(m, self.person)) {
            owners
                .entry(&matter.watcher)
                .or_default()
                .insert(&matter.id);
        }
        owners
            .into_iter()
            .flat_map(|(watcher, visible)| {
                self.journal_for(watcher)
                    .ok()
                    .and_then(|history| {
                        OccasionStore::new(history.parent()?.join("matters"))
                            .records()
                            .ok()
                    })
                    .into_iter()
                    .flat_map(|records| records.value)
                    .filter(move |r| {
                        visible.contains(&r.occasion.matter)
                            && matches!(
                                r.standing,
                                Standing::Said {
                                    answer: Some(_),
                                    ..
                                }
                            )
                    })
                    .map(|r| (r.occasion.matter.0, r.occasion.reason))
            })
            .collect()
    }

    fn occasion_store(&self) -> Result<OccasionStore, Refusal> {
        let vault = self.own_history()?.parent().expect("history is in vault");
        Ok(OccasionStore::new(vault.join("matters")))
    }

    pub(crate) fn occasion(
        &mut self,
        id: &str,
        reason: String,
        action: OccasionAction,
        now: Millis,
    ) -> Result<Value, Refusal> {
        let matter = book::find_visible(&self.book, self.person, id)?;
        let occasion = Occasion {
            matter: matter.id.clone(),
            reason,
        };
        let store = self.occasion_store()?;
        match action {
            OccasionAction::Claim(agent) => {
                let report = store.claim(&occasion, &agent, now).map_err(refused)?;
                if report.set_aside.is_some() {
                    self.warnings.push(SET_ASIDE_NOTICE.into());
                }
                Ok(match report.value {
                    Decision::Speak(standing) => json!({"speak":true,"standing":standing}),
                    Decision::Leave(standing) => json!({"speak":false,"standing":standing}),
                })
            }
            OccasionAction::Said(agent, to, text) => {
                store
                    .said(&occasion, &agent, &to, text, now)
                    .map_err(refused)?;
                Ok(json!({"recorded":true}))
            }
            OccasionAction::Answered(from, text) => {
                store.answer(&occasion, &from, text).map_err(refused)?;
                Ok(json!({"recorded":true}))
            }
        }
    }
}

const SET_ASIDE_NOTICE: &str = "An interrupted write was set aside; the prepared change stays readable in your private history.";

pub(crate) enum OccasionAction {
    Claim(AgentId),
    Said(AgentId, PersonId, String),
    Answered(PersonId, String),
}

fn scoped(error: StoreError, own: bool) -> Refusal {
    if own || matches!(error, StoreError::Conflict(_)) {
        refused(error)
    } else {
        Refusal::Invalid("the watcher's history is unavailable; reload before writing".into())
    }
}

fn private_load<T>(
    load: Result<Load<T>, StoreError>,
    warnings: &mut Vec<String>,
) -> Vec<Snapshot<T>> {
    match load {
        Ok(load) => {
            if load.set_aside.is_some() {
                warnings.push(SET_ASIDE_NOTICE.into());
            }
            warnings.extend(
                load.issues
                    .iter()
                    .map(|issue| format!("{}: {}", issue.path.display(), issue.error)),
            );
            load.records
        }
        Err(error) => {
            warnings.push(format!("private folder is unavailable: {error}"));
            Vec::new()
        }
    }
}

fn directory_records<T: matters_in_files::Record + Clone>(path: &Path) -> Vec<T> {
    Store::<T>::new(path)
        .scan()
        .map(|load| {
            load.records
                .iter()
                .map(|snapshot| snapshot.document().record.clone())
                .collect()
        })
        .unwrap_or_default()
}

fn previously_published(root: &Path, history: &Path, path: &Path) -> bool {
    let Ok(relative) = path.strip_prefix(root) else {
        return false;
    };
    fs::read_dir(history)
        .into_iter()
        .flatten()
        .flatten()
        .any(|entry| {
            let path = entry.path();
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.ends_with(".applied.json"))
                && read_json::<Batch>(&path)
                    .ok()
                    .flatten()
                    .is_some_and(|batch| {
                        batch
                            .changes
                            .iter()
                            .any(|change| change.file == relative && change.after.is_some())
                    })
        })
}
