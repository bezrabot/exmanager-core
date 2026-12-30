//! Persistent, single-writer occasions in the same folder as matter files.
//!
//! Each claim reads the current standing, applies the pure core decision, and
//! publishes the new standing while holding the folder history lock, which
//! serializes cooperating threads and processes alike.

use crate::store::{History, read_text};
use crate::{SetAside, StoreError};
use exmanager_core::Millis;
use exmanager_core::occasions::{AgentId, Decision, Occasion, Standing, claim};
use exmanager_core::people::PersonId;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fmt::Write;
use std::io;
use std::path::{Path, PathBuf};

type Result<T> = std::result::Result<T, StoreError>;

#[derive(Debug)]
pub struct Reported<T> {
    pub value: T,
    pub set_aside: Option<SetAside>,
}

/// The durable store for occasions belonging to one authorized matter folder.
///
/// Occasion files are hidden JSON files in the folder. Matter Markdown files
/// and occasion files share the lock in `.history`; undo never takes back an
/// occasion, or the same person would hear the same thing twice.
#[derive(Clone, Debug)]
pub struct OccasionStore {
    root: PathBuf,
}

impl OccasionStore {
    pub fn new(folder: impl Into<PathBuf>) -> Self {
        Self {
            root: folder.into(),
        }
    }

    /// Read one standing under the folder lock.
    pub fn read(&self, occasion: &Occasion) -> Result<Option<Standing>> {
        let _history = History::open(&self.root)?;
        read_standing(&self.root, occasion)
    }

    /// Atomically claim an occasion using the pure core rule.
    ///
    /// `Decision::Speak` means this caller owns the next message and the
    /// returned standing has already been persisted. `Decision::Leave` is the
    /// standing observed under the same lock.
    pub fn claim(
        &self,
        occasion: &Occasion,
        agent: &AgentId,
        now: Millis,
    ) -> Result<Reported<Decision>> {
        let history = History::open(&self.root)?;
        let file = occasion_file(occasion);
        let path = self.root.join(&file);
        let before = read_text(&path)?;
        let stored = before
            .as_deref()
            .map(|text| decode_entry(text, occasion, &path).map(|entry| entry.standing))
            .transpose()?;

        let decision = claim(stored.as_ref(), agent, now);
        if let Decision::Speak(standing) = &decision {
            let after = encode_entry(occasion, standing, &path)?;
            history.write_untracked(&file, before.as_deref(), &after)?;
        }
        Ok(Reported {
            value: decision,
            set_aside: history.set_aside,
        })
    }

    /// Replace this agent's durable claim with the text sent to the person.
    ///
    /// Only the agent recorded in the live claim may finish it. A later claim
    /// by another agent makes the old agent's completion fail rather than
    /// overwriting the new owner's work.
    pub fn said(
        &self,
        occasion: &Occasion,
        agent: &AgentId,
        to: &PersonId,
        text: impl Into<String>,
    ) -> Result<()> {
        let history = History::open(&self.root)?;
        let file = occasion_file(occasion);
        let path = self.root.join(&file);
        let before = read_text(&path)?;
        let Some(before_text) = before.as_deref() else {
            return Err(StoreError::NotClaimed(path));
        };
        let stored = decode_entry(before_text, occasion, &path)?.standing;
        let Standing::Claimed { by, .. } = stored else {
            return Err(StoreError::NotClaimed(path));
        };
        if by != *agent {
            return Err(StoreError::NotClaimed(path));
        }

        let standing = Standing::Said {
            by,
            to: to.clone(),
            text: text.into(),
            answer: None,
        };
        let after = encode_entry(occasion, &standing, &path)?;
        history.write_untracked(&file, Some(before_text), &after)
    }

    /// Store the first answer from the person addressed by the recorded message.
    /// A later answer is refused explicitly and never replaces the first.
    pub fn answer(
        &self,
        occasion: &Occasion,
        person: &PersonId,
        answer: impl Into<String>,
    ) -> Result<()> {
        let history = History::open(&self.root)?;
        let file = occasion_file(occasion);
        let path = self.root.join(&file);
        let before = read_text(&path)?.ok_or_else(|| StoreError::NotClaimed(path.clone()))?;
        let entry = decode_entry(&before, occasion, &path)?;
        let Standing::Said {
            by,
            to,
            text,
            answer: previous,
        } = entry.standing
        else {
            return Err(StoreError::NotClaimed(path));
        };
        if to != *person {
            return Err(StoreError::NotClaimed(path));
        }
        if previous.is_some() {
            return Err(StoreError::AlreadyAnswered(path));
        }
        let standing = Standing::Said {
            by,
            to,
            text,
            answer: Some(answer.into()),
        };
        let after = encode_entry(occasion, &standing, &path)?;
        history.write_untracked(&file, Some(&before), &after)
    }
}

fn read_standing(root: &Path, occasion: &Occasion) -> Result<Option<Standing>> {
    let file = occasion_file(occasion);
    let path = root.join(file);
    read_text(&path)?
        .as_deref()
        .map(|text| decode_entry(text, occasion, &path).map(|entry| entry.standing))
        .transpose()
}

#[derive(Serialize, Deserialize)]
struct OccasionEntry {
    matter: String,
    reason: String,
    standing: Standing,
}

fn encode_entry(occasion: &Occasion, standing: &Standing, path: &Path) -> Result<String> {
    serde_json::to_string(&OccasionEntry {
        matter: occasion.matter.0.clone(),
        reason: occasion.reason.clone(),
        standing: standing.clone(),
    })
    .map_err(|error| StoreError::Io {
        path: path.to_owned(),
        source: io::Error::new(io::ErrorKind::InvalidData, error),
    })
}

fn decode_entry(text: &str, occasion: &Occasion, path: &Path) -> Result<OccasionEntry> {
    let entry: OccasionEntry = serde_json::from_str(text).map_err(|error| StoreError::Io {
        path: path.to_owned(),
        source: io::Error::new(io::ErrorKind::InvalidData, error),
    })?;
    if entry.matter != occasion.matter.0 || entry.reason != occasion.reason {
        return Err(StoreError::Conflict(path.to_owned()));
    }
    Ok(entry)
}

fn occasion_file(occasion: &Occasion) -> String {
    let mut hasher = Sha256::new();
    hasher.update((occasion.matter.0.len() as u64).to_le_bytes());
    hasher.update(occasion.matter.0.as_bytes());
    hasher.update((occasion.reason.len() as u64).to_le_bytes());
    hasher.update(occasion.reason.as_bytes());
    let mut hex = String::new();
    for byte in hasher.finalize() {
        write!(&mut hex, "{byte:02x}").expect("writing to a String cannot fail");
    }
    format!(".occasion-{hex}.json")
}

#[cfg(test)]
mod tests {
    use super::*;
    use exmanager_core::matters::MatterId;

    fn occasion(matter: &str, reason: &str) -> Occasion {
        Occasion {
            matter: MatterId(matter.into()),
            reason: reason.into(),
        }
    }

    fn agent(id: &str) -> AgentId {
        AgentId(id.into())
    }

    #[test]
    fn occasion_file_is_stable_and_injective_for_text_inputs() {
        let a = occasion("a", "bc");
        let b = occasion("ab", "c");
        assert_eq!(occasion_file(&a), occasion_file(&a));
        assert_ne!(occasion_file(&a), occasion_file(&b));
        assert!(occasion_file(&a).ends_with(".json"));
        assert!(
            occasion_file(&occasion(
                "mmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmm",
                &"повод".repeat(100)
            ))
            .len()
                < 100
        );
    }

    #[test]
    fn standings_round_trip_as_json() {
        let standing = Standing::Said {
            by: agent("dot"),
            to: PersonId("invented-person".into()),
            text: "Invented text".into(),
            answer: Some("Invented answer".into()),
        };
        let path = Path::new("occasion.json");
        let text = encode_entry(&occasion("m", "r"), &standing, path).unwrap();
        assert_eq!(
            decode_entry(&text, &occasion("m", "r"), path)
                .unwrap()
                .standing,
            standing
        );
    }
}
