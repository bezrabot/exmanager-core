use crate::{Document, ParseError, Record, format_document, record_to_text, text_to_record};
use serde::{Deserialize, Serialize};
use std::ffi::OsStr;
use std::fmt;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Write};
use std::marker::PhantomData;
use std::path::{Path, PathBuf};
use tempfile::NamedTempFile;

#[derive(Debug)]
pub enum StoreError {
    Io { path: PathBuf, source: io::Error },
    Parse(ParseError),
    Encode(serde_yaml_ng::Error),
    InvalidId(String),
    WrongFile(PathBuf),
    Conflict(PathBuf),
    NotClaimed(PathBuf),
    AlreadyAnswered(PathBuf),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => write!(f, "{}: {source}", path.display()),
            Self::Parse(error) => error.fmt(f),
            Self::Encode(error) => error.fmt(f),
            Self::InvalidId(id) => write!(f, "id {id:?} is not a plain file name"),
            Self::WrongFile(path) => {
                write!(f, "{} does not match the record's location", path.display())
            }
            Self::Conflict(path) => write!(
                f,
                "{} changed on disk; reload before writing",
                path.display()
            ),
            Self::NotClaimed(path) => write!(f, "{} has no claim by this agent", path.display()),
            Self::AlreadyAnswered(path) => write!(f, "{} already has an answer", path.display()),
        }
    }
}

impl std::error::Error for StoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Parse(source) => Some(source),
            Self::Encode(source) => Some(source),
            _ => None,
        }
    }
}

type Result<T> = std::result::Result<T, StoreError>;

/// One record as read from disk, with the exact text used to detect stale edits.
#[derive(Debug)]
pub struct Snapshot<T> {
    path: PathBuf,
    text: String,
    document: Document<T>,
}

impl<T> Snapshot<T> {
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn document(&self) -> &Document<T> {
        &self.document
    }
}

impl<T: Record> Snapshot<T> {
    pub fn replacement(&self, record: &T) -> Result<String> {
        if record.id() != self.document.record.id() {
            return Err(StoreError::WrongFile(self.path.clone()));
        }
        format_document(record, &self.document.extra, &self.document.body)
            .map_err(StoreError::Encode)
    }
}

#[derive(Debug)]
pub struct LoadIssue {
    pub path: PathBuf,
    pub error: StoreError,
}

#[derive(Debug)]
pub struct Load<T> {
    pub records: Vec<Snapshot<T>>,
    pub issues: Vec<LoadIssue>,
    pub set_aside: Option<SetAside>,
}

/// A prepared change from an interrupted write that could neither be applied
/// nor dropped, because its file was hand-edited while the program was down.
/// The hand edit is untouched; the interrupted change stays readable as a
/// `.history` revision.
#[derive(Debug, PartialEq, Eq)]
pub struct SetAside {
    /// The record file the person edited by hand.
    pub file: PathBuf,
    /// The `.history` revision keeping the interrupted change readable.
    pub kept_at: PathBuf,
}

impl fmt::Display for SetAside {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} was hand-edited after an interrupted write; the prepared change stays readable in {}",
            self.file.display(),
            self.kept_at.display()
        )
    }
}

/// The outcome of one store write.
#[derive(Debug)]
pub struct Committed {
    /// Whether the change took effect; `undo_last` with nothing to undo
    /// reports false, `create` and `update` report true on success.
    pub applied: bool,
    /// A prepared change from an earlier interrupted write, set aside while
    /// opening the history because its file was hand-edited meanwhile.
    pub set_aside: Option<SetAside>,
}

/// One entity type in an existing, caller-authorized local folder.
///
/// Cooperating store writers are serialized. For hand edits, the store checks
/// the exact file contents again immediately before atomic publication. An
/// editor writing concurrently with the final check and rename must cooperate
/// with the store's lock to eliminate that race.
pub struct Store<T> {
    root: PathBuf,
    kind: PhantomData<T>,
}

impl<T: Record> Store<T> {
    pub fn new(folder: impl Into<PathBuf>) -> Self {
        Self {
            root: folder.into(),
            kind: PhantomData,
        }
    }

    /// Read all Markdown files, reporting individual failures without losing
    /// the valid records. The history directory is not part of the records.
    pub fn load(&self) -> Result<Load<T>> {
        let mut history = History::open(&self.root)?;
        let mut load = self.scan()?;
        load.set_aside = history.set_aside.take();
        Ok(load)
    }

    /// Scan a folder whose journal, if any, is managed separately.
    pub fn scan(&self) -> Result<Load<T>> {
        let mut load = Load {
            records: Vec::new(),
            issues: Vec::new(),
            set_aside: None,
        };
        for entry in fs::read_dir(&self.root).map_err(at(&self.root))? {
            let path = match entry {
                Ok(entry) => entry.path(),
                Err(source) => {
                    load.issues.push(LoadIssue {
                        path: self.root.clone(),
                        error: at(&self.root)(source),
                    });
                    continue;
                }
            };
            if path.extension() != Some(OsStr::new("md")) {
                continue;
            }
            match self.read(&path) {
                Ok(record) => load.records.push(record),
                Err(error) => load.issues.push(LoadIssue { path, error }),
            }
        }
        load.records.sort_by(|a, b| a.path.cmp(&b.path));
        load.issues.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(load)
    }

    /// Create a record without replacing an existing file, even a broken one.
    pub fn create(&self, document: &Document<T>) -> Result<Committed> {
        let id = document.record.id();
        let file = file_name(id)?;
        let text = record_to_text(document).map_err(StoreError::Encode)?;
        let history = History::open(&self.root)?;
        history.commit(Change {
            file,
            before: None,
            after: Some(text),
        })?;
        Ok(Committed {
            applied: true,
            set_aside: history.set_aside,
        })
    }

    /// Replace the typed fields without changing the id, unknown fields, or
    /// Markdown body. A stale snapshot is a conflict, not a forced write.
    pub fn update(&self, snapshot: &Snapshot<T>, record: T) -> Result<Committed> {
        let file = file_name(snapshot.document.record.id())?;
        if record.id() != snapshot.document.record.id() || self.root.join(&file) != snapshot.path {
            return Err(StoreError::WrongFile(snapshot.path.clone()));
        }
        let after = snapshot.replacement(&record)?;
        let history = History::open(&self.root)?;
        history.commit(Change {
            file,
            before: Some(snapshot.text.clone()),
            after: Some(after),
        })?;
        Ok(Committed {
            applied: true,
            set_aside: history.set_aside,
        })
    }

    /// Restore the exact bytes before the folder's latest store change (or
    /// remove its newly created file). Refuse to undo over a hand edit. Undo
    /// is itself recorded, so applying it twice redoes the original change.
    /// Reports `applied == false` when there is nothing to undo.
    pub fn undo_last(&self) -> Result<Committed> {
        undo_last(&self.root)
    }

    fn read(&self, path: &Path) -> Result<Snapshot<T>> {
        let text = read_text(path)?.ok_or_else(|| at(path)(io::ErrorKind::NotFound.into()))?;
        let document = text_to_record::<T>(&text).map_err(StoreError::Parse)?;
        if path.file_name() != Some(OsStr::new(&file_name(document.record.id())?)) {
            return Err(StoreError::WrongFile(path.to_owned()));
        }
        Ok(Snapshot {
            path: path.to_owned(),
            text,
            document,
        })
    }
}

pub fn file_name(id: &str) -> Result<String> {
    if id.is_empty()
        || matches!(id, "." | "..")
        || id.contains(['/', '\\', ':'])
        || id.chars().any(char::is_control)
    {
        return Err(StoreError::InvalidId(id.into()));
    }
    Ok(format!("{id}.md"))
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Change {
    pub(crate) file: String,
    pub(crate) before: Option<String>,
    pub(crate) after: Option<String>,
}

impl Change {
    fn reversed(self) -> Self {
        Self {
            file: self.file,
            before: self.after,
            after: self.before,
        }
    }
}

/// The folder lock covers both the prepared change and its immutable revision.
/// After an interruption, only the prepared entry needs reconciliation.
pub(crate) struct History<'a> {
    root: &'a Path,
    directory: PathBuf,
    _lock: File,
    /// A prepared change set aside while opening, because its file was
    /// hand-edited after the interruption.
    pub(crate) set_aside: Option<SetAside>,
}

impl<'a> History<'a> {
    pub(crate) fn open(root: &'a Path) -> Result<Self> {
        let directory = root.join(".history");
        let mut builder = DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        match builder.create(&directory) {
            Ok(()) => sync_folder(root)?,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                if !fs::symlink_metadata(&directory)
                    .map_err(at(&directory))?
                    .is_dir()
                {
                    return Err(at(&directory)(io::Error::other(
                        "not a local history directory",
                    )));
                }
            }
            Err(error) => return Err(at(&directory)(error)),
        }
        let path = directory.join("lock");
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .map_err(at(&path))?;
        lock.lock().map_err(at(&path))?;
        let mut history = Self {
            root,
            directory,
            _lock: lock,
            set_aside: None,
        };
        history.recover_pending()?;
        Ok(history)
    }

    fn pending(&self) -> PathBuf {
        self.directory.join("pending.json")
    }

    pub(crate) fn revision(&self, number: u64) -> PathBuf {
        self.directory.join(format!("{number}.json"))
    }

    fn latest(&self) -> Result<Option<u64>> {
        let mut latest = None;
        for entry in fs::read_dir(&self.directory).map_err(at(&self.directory))? {
            let path = entry.map_err(at(&self.directory))?.path();
            if let Some(number) = path
                .file_name()
                .and_then(OsStr::to_str)
                .and_then(|name| name.strip_suffix(".json"))
                .and_then(|stem| {
                    stem.strip_suffix(".set-aside")
                        .unwrap_or(stem)
                        .parse::<u64>()
                        .ok()
                })
            {
                latest = latest.max(Some(number));
            }
        }
        Ok(latest)
    }

    fn finish(&self, pending: &Path, revision: &Path) -> Result<()> {
        fs::rename(pending, revision).map_err(at(revision))?;
        sync_folder(&self.directory)
    }

    fn next_revision(&self) -> Result<PathBuf> {
        let next = self
            .latest()?
            .unwrap_or(0)
            .checked_add(1)
            .ok_or_else(|| at(&self.directory)(io::Error::other("history is full")))?;
        Ok(self.revision(next))
    }

    fn recover_pending(&mut self) -> Result<()> {
        let pending = self.pending();
        let Some(text) = read_text(&pending)? else {
            return Ok(());
        };
        let change = parse_change(&text, &pending)?;
        let target = self.root.join(&change.file);
        let actual = read_text(&target)?;
        if actual == change.after {
            let revision = self.next_revision()?;
            self.finish(&pending, &revision)
        } else if actual == change.before {
            fs::remove_file(&pending).map_err(at(&pending))?;
            sync_folder(&self.directory)
        } else {
            // The person edited the file while the program was down: keep the
            // interrupted change readable as a revision and let every write
            // resume without touching the hand edit.
            let revision = self.next_revision()?.with_extension("set-aside.json");
            self.finish(&pending, &revision)?;
            self.set_aside = Some(SetAside {
                file: target,
                kept_at: revision,
            });
            Ok(())
        }
    }

    /// Atomically replace an occasion without adding it to record undo.
    pub(crate) fn write_untracked(
        &self,
        file: &str,
        before: Option<&str>,
        after: &str,
    ) -> Result<()> {
        let target = self.root.join(file);
        expect_current(&target, before)?;
        let staged = stage(self.root, after.as_bytes())?;
        publish(staged, &target, before.is_some())?;
        sync_folder(self.root)
    }

    pub(crate) fn commit(&self, change: Change) -> Result<()> {
        let target = self.root.join(&change.file);
        expect_current(&target, change.before.as_deref())?;
        if change.before == change.after {
            return Ok(());
        }
        let staged = change
            .after
            .as_ref()
            .map(|text| stage(self.root, text.as_bytes()))
            .transpose()?;
        let revision = self.next_revision()?;
        let pending = self.pending();
        let bytes =
            serde_json::to_vec(&change).map_err(|error| at(&pending)(io::Error::other(error)))?;
        let journal = stage(&self.directory, &bytes)?;
        publish(journal, &pending, false)?;
        sync_folder(&self.directory)?;

        let applied =
            expect_current(&target, change.before.as_deref()).and_then(|()| match staged {
                Some(temp) => publish(temp, &target, change.before.is_some()),
                None => fs::remove_file(&target).map_err(at(&target)),
            });
        if let Err(error) = applied {
            fs::remove_file(&pending).map_err(at(&pending))?;
            sync_folder(&self.directory)?;
            return Err(error);
        }
        sync_folder(self.root)?;
        self.finish(&pending, &revision)
    }
}

pub(crate) fn undo_last(root: &Path) -> Result<Committed> {
    let history = History::open(root)?;
    let Some(number) = history.latest()? else {
        return Ok(Committed {
            applied: false,
            set_aside: history.set_aside,
        });
    };
    let revision = history.revision(number);
    let aside = revision.with_extension("set-aside.json");
    if read_text(&aside)?.is_some() {
        let change = read_change(&aside)?;
        return Err(StoreError::Conflict(root.join(change.file)));
    }
    let change = read_change(&revision)?;
    history.commit(change.reversed())?;
    Ok(Committed {
        applied: true,
        set_aside: history.set_aside,
    })
}

fn parse_change(text: &str, path: &Path) -> Result<Change> {
    let change: Change = serde_json::from_str(text)
        .map_err(|error| at(path)(io::Error::new(io::ErrorKind::InvalidData, error)))?;
    validate_change_file(&change.file)?;
    Ok(change)
}

fn validate_change_file(file: &str) -> Result<()> {
    let path = Path::new(file);
    if path.file_name().and_then(OsStr::to_str) != Some(file)
        || file.is_empty()
        || matches!(file, "." | "..")
        || file.contains(['/', '\\', ':'])
        || file.chars().any(char::is_control)
        || path.file_stem().is_none_or(|stem| stem.is_empty())
        || !matches!(
            path.extension().and_then(OsStr::to_str),
            Some("md" | "json")
        )
    {
        return Err(StoreError::InvalidId(file.into()));
    }
    Ok(())
}

pub(crate) fn read_change(path: &Path) -> Result<Change> {
    let text = read_text(path)?.ok_or_else(|| at(path)(io::ErrorKind::NotFound.into()))?;
    parse_change(&text, path)
}

pub(crate) fn at(path: &Path) -> impl FnOnce(io::Error) -> StoreError + '_ {
    |source| StoreError::Io {
        path: path.to_owned(),
        source,
    }
}

pub(crate) fn read_text(path: &Path) -> Result<Option<String>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => fs::read_to_string(path).map(Some).map_err(at(path)),
        Ok(_) => Err(at(path)(io::Error::new(
            io::ErrorKind::InvalidData,
            "not a regular file",
        ))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(at(path)(error)),
    }
}

pub(crate) fn expect_current(path: &Path, expected: Option<&str>) -> Result<()> {
    match read_text(path) {
        Ok(text) if text.as_deref() == expected => Ok(()),
        Ok(_) => Err(StoreError::Conflict(path.to_owned())),
        Err(StoreError::Io { source, .. }) if source.kind() == io::ErrorKind::InvalidData => {
            Err(StoreError::Conflict(path.to_owned()))
        }
        Err(error) => Err(error),
    }
}

pub(crate) fn stage(folder: &Path, bytes: &[u8]) -> Result<NamedTempFile> {
    let mut temp = NamedTempFile::new_in(folder).map_err(at(folder))?;
    temp.write_all(bytes).map_err(at(folder))?;
    temp.as_file().sync_all().map_err(at(folder))?;
    Ok(temp)
}

pub(crate) fn publish(temp: NamedTempFile, path: &Path, replace: bool) -> Result<()> {
    let result = if replace {
        temp.persist(path)
    } else {
        temp.persist_noclobber(path)
    };
    result.map(|_| ()).map_err(|error| {
        if error.error.kind() == io::ErrorKind::AlreadyExists {
            StoreError::Conflict(path.to_owned())
        } else {
            at(path)(error.error)
        }
    })
}

pub(crate) fn sync_folder(path: &Path) -> Result<()> {
    if cfg!(unix) {
        File::open(path)
            .and_then(|dir| dir.sync_all())
            .map_err(at(path))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn record_file_names_are_flat_and_reject_paths() {
        assert_eq!(file_name("case.7").unwrap(), "case.7.md");
        for id in ["", ".", "..", "../case", "a/b", "a\\b", "C:case", "a\0b"] {
            assert!(matches!(file_name(id), Err(StoreError::InvalidId(_))));
        }
    }

    #[test]
    fn journal_keeps_exact_bytes_and_undo_swaps_before_and_after() {
        let text = r#"{"file":"case.md","before":"a\r\n","after":null}"#;
        let change = parse_change(text, Path::new("revision.json")).unwrap();
        assert_eq!(
            change.reversed(),
            Change {
                file: "case.md".into(),
                before: None,
                after: Some("a\r\n".into())
            }
        );
        for file in ["../case.md", "lock", ".md"] {
            let invalid = serde_json::json!({"file": file, "before": null, "after": "x"});
            assert!(parse_change(&invalid.to_string(), Path::new("revision.json")).is_err());
        }
    }
}
