//! Persistent, single-writer occasions in the same folder as matter files.
//!
//! Each claim reads the current standing, applies the pure core decision, and
//! publishes the new standing while holding the folder history lock. The
//! journal therefore serializes cooperating threads and processes alike.

use crate::StoreError;
use crate::store::{Change, History, read_text, undo_last};
use exmanager_core::Millis;
use exmanager_core::occasions::{AgentId, Decision, Occasion, Standing, claim};
use exmanager_core::people::PersonId;
use std::io;
use std::path::{Path, PathBuf};

type Result<T> = std::result::Result<T, StoreError>;

/// The durable store for occasions belonging to one authorized matter folder.
///
/// Occasion files are hidden JSON files in the folder. Matter Markdown files
/// and occasion files share `.history`, its lock, and its undo sequence.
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
    pub fn claim(&self, occasion: &Occasion, agent: &AgentId, now: Millis) -> Result<Decision> {
        let history = History::open(&self.root)?;
        let file = occasion_file(occasion);
        let path = self.root.join(&file);
        let before = read_text(&path)?;
        let stored = before
            .as_deref()
            .map(|text| decode_standing(text, &path))
            .transpose()?;

        match claim(stored.as_ref(), agent, now) {
            Decision::Leave(standing) => Ok(Decision::Leave(standing)),
            Decision::Speak(standing) => {
                let after = encode_standing(&standing, &path)?;
                history.commit(Change {
                    file,
                    before,
                    after: Some(after),
                })?;
                Ok(Decision::Speak(standing))
            }
        }
    }

    /// Replace this agent's durable claim with the text sent and the answer
    /// received from the person.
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
        answer: Option<String>,
    ) -> Result<()> {
        let history = History::open(&self.root)?;
        let file = occasion_file(occasion);
        let path = self.root.join(&file);
        let before = read_text(&path)?;
        let Some(before_text) = before.as_deref() else {
            return Err(StoreError::NotClaimed(path));
        };
        let stored = decode_standing(before_text, &path)?;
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
            answer,
        };
        let after = encode_standing(&standing, &path)?;
        history.commit(Change {
            file,
            before: Some(before_text.into()),
            after: Some(after),
        })
    }

    /// Undo the latest matter or occasion change in this folder.
    pub fn undo_last(&self) -> Result<bool> {
        undo_last(&self.root)
    }
}

fn read_standing(root: &Path, occasion: &Occasion) -> Result<Option<Standing>> {
    let file = occasion_file(occasion);
    let path = root.join(file);
    read_text(&path)?
        .as_deref()
        .map(|text| decode_standing(text, &path))
        .transpose()
}

fn encode_standing(standing: &Standing, path: &Path) -> Result<String> {
    serde_json::to_string(standing).map_err(|error| StoreError::Io {
        path: path.to_owned(),
        source: io::Error::new(io::ErrorKind::InvalidData, error),
    })
}

fn decode_standing(text: &str, path: &Path) -> Result<Standing> {
    serde_json::from_str(text).map_err(|error| StoreError::Io {
        path: path.to_owned(),
        source: io::Error::new(io::ErrorKind::InvalidData, error),
    })
}

fn occasion_file(occasion: &Occasion) -> String {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&(occasion.matter.0.len() as u64).to_le_bytes());
    bytes.extend_from_slice(occasion.matter.0.as_bytes());
    bytes.extend_from_slice(&(occasion.reason.len() as u64).to_le_bytes());
    bytes.extend_from_slice(occasion.reason.as_bytes());

    let mut hex = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write;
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
        let text = encode_standing(&standing, path).unwrap();
        assert_eq!(decode_standing(&text, path).unwrap(), standing);
    }
}
