//! A durable batch for a caller that already holds a lock covering all targets.
//! The journal lives in the authorized vault, not beside the public targets.

pub use crate::store::read_text;
use crate::store::{SetAside, StoreError, at, expect_current, publish, stage, sync_folder};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs;
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};

type Result<T> = std::result::Result<T, StoreError>;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Replacement {
    /// Relative to the data root.
    pub file: PathBuf,
    pub before: Option<String>,
    pub after: Option<String>,
}

impl Replacement {
    pub fn reversed(&self) -> Self {
        Self {
            file: self.file.clone(),
            before: self.after.clone(),
            after: self.before.clone(),
        }
    }
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Batch {
    pub key: String,
    pub changes: Vec<Replacement>,
    pub undo: Vec<Replacement>,
}

pub enum Revision {
    Applied(Batch),
    SetAside,
}

pub struct Journal<'a> {
    root: &'a Path,
    dir: &'a Path,
}

impl<'a> Journal<'a> {
    pub fn new(root: &'a Path, history: &'a Path) -> Self {
        Self { root, dir: history }
    }

    fn file(&self, key: &str, suffix: &str) -> Result<PathBuf> {
        if key.is_empty() || !key.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-') {
            return Err(StoreError::InvalidId(key.into()));
        }
        Ok(self.dir.join(format!("mcp-{key}.{suffix}.json")))
    }

    fn pending(&self) -> PathBuf {
        self.dir.join("mcp-pending.json")
    }

    pub fn revision(&self, key: &str) -> Result<Option<Revision>> {
        if let Some(batch) = read_json(&self.file(key, "applied")?)? {
            Ok(Some(Revision::Applied(batch)))
        } else if read_text(&self.file(key, "set-aside")?)?.is_some() {
            Ok(Some(Revision::SetAside))
        } else {
            Ok(None)
        }
    }

    pub fn commit(&self, batch: &Batch) -> Result<()> {
        for change in &batch.changes {
            let path = self.target(&change.file)?;
            expect_current(&path, change.before.as_deref())?;
        }
        if self.revision(&batch.key)?.is_some() {
            return Err(StoreError::Conflict(self.file(&batch.key, "applied")?));
        }
        write_json(&self.pending(), batch, false)?;
        match self.recover()? {
            None => Ok(()),
            Some(report) => Err(StoreError::Conflict(report.file)),
        }
    }

    /// Resume a durable intent. Each replacement accepts its exact before or
    /// after bytes, so a crash after any publication is safe to retry.
    /// A concurrent hand edit is never overwritten.
    pub fn recover(&self) -> Result<Option<SetAside>> {
        let pending = self.pending();
        let Some(batch) = read_json::<Batch>(&pending)? else {
            return Ok(None);
        };
        let aside = self.file(&batch.key, "set-aside")?;
        let mut targets = Vec::new();
        for change in &batch.changes {
            let path = self.target(&change.file)?;
            if progress_at(&path, change)? == Progress::Conflict {
                return self.set_aside(&pending, aside, path);
            }
            targets.push((path, change));
        }
        for (path, change) in targets {
            let parent = path.parent().expect("target has parent");
            clear_staged(parent)?;
            let now = progress_at(&path, change)?;
            if now == Progress::Conflict {
                return self.set_aside(&pending, aside, path);
            }
            if now == Progress::Ready {
                let staged = change
                    .after
                    .as_ref()
                    .map(|text| stage_replacement(parent, text.as_bytes()))
                    .transpose()?;
                match progress_at(&path, change)? {
                    Progress::Done => {}
                    Progress::Conflict => return self.set_aside(&pending, aside, path),
                    Progress::Ready => match staged {
                        Some(temp) => publish(temp, &path, change.before.is_some())?,
                        None => fs::remove_file(&path).map_err(at(&path))?,
                    },
                }
            }
            // An earlier process might have published but not synced yet.
            // Make a removal durable before publishing a move's destination.
            sync_folder(parent)?;
        }
        self.finish(&pending, &self.file(&batch.key, "applied")?)?;
        Ok(None)
    }

    /// Mark existing and newly kept intents as reported without touching them.
    /// The caller holds the lock for this journal and reports only to its owner.
    pub fn take_set_aside_notice(&self) -> Result<bool> {
        let path = self.dir.join("mcp-set-aside-notices.json");
        let previous: Option<BTreeSet<String>> = read_json(&path)?;
        let exists = previous.is_some();
        let mut reported = previous.unwrap_or_default();
        let count = reported.len();
        for entry in fs::read_dir(self.dir).map_err(at(self.dir))? {
            let name = entry.map_err(at(self.dir))?.file_name();
            if let Some(name) = name.to_str()
                && name.starts_with("mcp-")
                && name.ends_with(".set-aside.json")
            {
                reported.insert(name.to_owned());
            }
        }
        let changed = reported.len() != count;
        if changed {
            write_json(&path, &reported, exists)?;
        }
        Ok(changed)
    }

    fn target(&self, file: &Path) -> Result<PathBuf> {
        if !relative(file) {
            return Err(StoreError::WrongFile(file.to_owned()));
        }
        // Do not follow symlink directories into another vault.
        let parent = file.parent().expect("relative file has parent");
        let mut path = self.root.to_owned();
        for part in parent.components() {
            path.push(part);
            if !fs::symlink_metadata(&path).map_err(at(&path))?.is_dir() {
                return Err(StoreError::WrongFile(path));
            }
        }
        Ok(self.root.join(file))
    }

    fn set_aside(
        &self,
        pending: &Path,
        kept_at: PathBuf,
        file: PathBuf,
    ) -> Result<Option<SetAside>> {
        self.finish(pending, &kept_at)?;
        Ok(Some(SetAside { file, kept_at }))
    }

    fn finish(&self, pending: &Path, revision: &Path) -> Result<()> {
        fs::rename(pending, revision).map_err(at(revision))?;
        sync_folder(self.dir)
    }
}

const STAGE_PREFIX: &str = ".mcp-stage-";

fn stage_replacement(folder: &Path, bytes: &[u8]) -> Result<tempfile::NamedTempFile> {
    let mut temp = tempfile::Builder::new()
        .prefix(STAGE_PREFIX)
        .tempfile_in(folder)
        .map_err(at(folder))?;
    temp.write_all(bytes).map_err(at(folder))?;
    temp.as_file().sync_all().map_err(at(folder))?;
    Ok(temp)
}

/// Remove unpublished batch temporaries after a crash. The whole intent was
/// synced in the private vault before any of these files were created.
/// The caller must hold the lock covering this folder.
pub fn clear_staged(folder: &Path) -> Result<()> {
    for entry in fs::read_dir(folder).map_err(at(folder))? {
        let path = entry.map_err(at(folder))?.path();
        if path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with(STAGE_PREFIX))
        {
            fs::remove_file(&path).map_err(at(&path))?;
        }
    }
    Ok(())
}

pub fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    read_text(path)?
        .map(|text| {
            serde_json::from_str(&text)
                .map_err(|error| at(path)(io::Error::new(io::ErrorKind::InvalidData, error)))
        })
        .transpose()
}

pub fn write_json<T: Serialize>(path: &Path, value: &T, replace: bool) -> Result<()> {
    let folder = path
        .parent()
        .ok_or_else(|| StoreError::WrongFile(path.to_owned()))?;
    let bytes = serde_json::to_vec(value).map_err(|error| at(path)(io::Error::other(error)))?;
    publish(stage(folder, &bytes)?, path, replace)?;
    sync_folder(folder)
}

/// Sync the directory entry too, including for a journal on a different mount.
pub fn ensure_dir(path: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    match builder.create(path) {
        Ok(()) => sync_folder(
            path.parent()
                .ok_or_else(|| StoreError::WrongFile(path.to_owned()))?,
        ),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            if fs::symlink_metadata(path).map_err(at(path))?.is_dir() {
                Ok(())
            } else {
                Err(StoreError::WrongFile(path.to_owned()))
            }
        }
        Err(error) => Err(at(path)(error)),
    }
}

fn relative(file: &Path) -> bool {
    file.file_name().is_some()
        && file
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
}

#[derive(Debug, PartialEq, Eq)]
enum Progress {
    Ready,
    Done,
    Conflict,
}

fn progress(now: &Option<String>, change: &Replacement) -> Progress {
    if now == &change.after {
        Progress::Done
    } else if now == &change.before {
        Progress::Ready
    } else {
        Progress::Conflict
    }
}

fn progress_at(path: &Path, change: &Replacement) -> Result<Progress> {
    match read_text(path) {
        Ok(now) => Ok(progress(&now, change)),
        Err(StoreError::Io { source, .. }) if source.kind() == io::ErrorKind::InvalidData => {
            Ok(Progress::Conflict)
        }
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn move_to_private() -> Batch {
        Batch {
            key: "7".into(),
            changes: vec![
                Replacement {
                    file: "shared/case.md".into(),
                    before: Some("shared".into()),
                    after: None,
                },
                Replacement {
                    file: "private/case.md".into(),
                    before: None,
                    after: Some("private".into()),
                },
            ],
            undo: vec![],
        }
    }

    #[test]
    fn paths_and_progress_are_decided_without_io() {
        assert!(relative(Path::new("shared/case.md")));
        for path in ["", "../case.md", "/case.md", "shared/../case.md"] {
            assert!(!relative(Path::new(path)));
        }
        let before = &move_to_private().changes[0];
        assert_eq!(before.reversed().reversed(), *before);
        assert_eq!(progress(&Some("shared".into()), before), Progress::Ready);
        assert_eq!(progress(&None, before), Progress::Done);
        assert_eq!(progress(&Some("edited".into()), before), Progress::Conflict);
    }

    #[test]
    fn an_interrupted_unshare_keeps_private_bytes_out_of_shared_storage() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let shared = root.join("shared");
        let private = root.join("private");
        let history = private.join(".history");
        fs::create_dir(&shared).unwrap();
        fs::create_dir(&private).unwrap();
        fs::create_dir(&history).unwrap();
        let journal = Journal::new(root, &history);
        let plan = move_to_private();
        fs::write(shared.join("case.md"), "shared").unwrap();
        write_json(&journal.pending(), &plan, false).unwrap();
        // Durable intent, then crash between removing the shared file and
        // publishing the private copy.
        fs::remove_file(shared.join("case.md")).unwrap();
        fs::write(shared.join(".mcp-stage-interrupted"), "shared").unwrap();
        assert_eq!(journal.recover().unwrap(), None);
        assert_eq!(
            fs::read_to_string(private.join("case.md")).unwrap(),
            "private"
        );
        assert_eq!(fs::read_dir(shared).unwrap().count(), 0);
        assert!(
            matches!(journal.revision("7").unwrap(), Some(Revision::Applied(done)) if done == plan)
        );
        assert_eq!(journal.recover().unwrap(), None);
    }
}
