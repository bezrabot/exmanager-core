//! Pure placement and the exact bytes needed to apply and take back an edit.

use crate::book::{Edit, Find, FindChange, Refusal};
use exmanager_core::matters::{Matter, State};
use exmanager_core::people::PersonId;
use matters_in_files::batch::{Batch, Replacement};
use matters_in_files::{Document, Snapshot, StoreError, file_name, record_to_text};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

pub(super) fn private(person: &PersonId) -> Result<PathBuf, StoreError> {
    file_name(&person.0)?;
    Ok(Path::new("private").join(&person.0))
}

pub(super) fn matter_folder(matter: &Matter) -> Result<PathBuf, StoreError> {
    if matter.viewers.is_empty() {
        Ok(private(&matter.watcher)?.join("matters"))
    } else {
        Ok(PathBuf::from("shared"))
    }
}

pub(super) fn key(actor: &PersonId, number: usize) -> String {
    format!("{:x}-{number}", Sha256::digest(actor.0.as_bytes()))
}

pub(super) fn conflict() -> Refusal {
    Refusal::Invalid("Conflict: changed on disk or no longer visible; reload before writing".into())
}

pub(super) fn refused(error: StoreError) -> Refusal {
    match error {
        StoreError::Conflict(_) => conflict(),
        other => Refusal::Invalid(other.to_string()),
    }
}

pub(super) fn owner<'a>(actor: &'a PersonId, edit: &'a Edit) -> Result<&'a PersonId, Refusal> {
    let owner = edit
        .matters
        .first()
        .map_or(actor, |(_, matter)| &matter.watcher);
    if edit
        .matters
        .iter()
        .any(|(_, matter)| &matter.watcher != owner)
        || (!edit.finds.is_empty() && owner != actor)
    {
        return Err(Refusal::Invalid("one edit must have one watcher".into()));
    }
    Ok(owner)
}

pub(super) fn plan(
    key: String,
    root: &Path,
    actor: &PersonId,
    edit: &Edit,
    matters: &[Snapshot<Matter>],
    finds: &[Snapshot<Find>],
) -> Result<Batch, Refusal> {
    let mut changes = Vec::new();
    let mut undo = Vec::new();
    for (before, after) in &edit.matters {
        let new_path = matter_folder(after)
            .map_err(refused)?
            .join(file_name(&after.id.0).map_err(refused)?);
        if let Some(before) = before {
            let old_path = matter_folder(before)
                .map_err(refused)?
                .join(file_name(&before.id.0).map_err(refused)?);
            let snapshot = matters
                .iter()
                .find(|snap| snap.path() == root.join(&old_path))
                .filter(|snap| &snap.document().record == before)
                .ok_or_else(conflict)?;
            let first = changes.len();
            let updated = snapshot.replacement(after).map_err(refused)?;
            let old = Some(snapshot.text().to_owned());
            if old_path == new_path {
                changes.push(Replacement {
                    file: old_path,
                    before: old,
                    after: Some(updated),
                });
            } else {
                // Never stage a private result in the shared folder. Remove
                // the obsolete source before making the destination visible.
                changes.push(Replacement {
                    file: old_path,
                    before: old,
                    after: None,
                });
                changes.push(Replacement {
                    file: new_path,
                    before: None,
                    after: Some(updated),
                });
            }
            undo.extend(changes[first..].iter().map(Replacement::reversed));
        } else {
            let text = record_to_text(&Document::new(after.clone()))
                .map_err(StoreError::Encode)
                .map_err(refused)?;
            let dropped = Matter {
                state: State::Dropped,
                ..after.clone()
            };
            let dropped = record_to_text(&Document::new(dropped))
                .map_err(StoreError::Encode)
                .map_err(refused)?;
            changes.push(Replacement {
                file: new_path.clone(),
                before: None,
                after: Some(text.clone()),
            });
            undo.push(Replacement {
                file: new_path,
                before: Some(text),
                after: Some(dropped),
            });
        }
    }
    for change in &edit.finds {
        let (before, after) = match change {
            FindChange::New(after) => (None, after),
            FindChange::Answered { before, after } => (Some(before), after),
        };
        if &after.person != actor || before.is_some_and(|find| &find.person != actor) {
            return Err(conflict());
        }
        let path = private(actor)
            .map_err(refused)?
            .join("finds")
            .join(file_name(&after.id).map_err(refused)?);
        let (before, after) = if let Some(before) = before {
            let snapshot = finds
                .iter()
                .find(|snap| snap.path() == root.join(&path))
                .filter(|snap| &snap.document().record == before)
                .ok_or_else(conflict)?;
            (
                Some(snapshot.text().to_owned()),
                snapshot.replacement(after).map_err(refused)?,
            )
        } else {
            let text = record_to_text(&Document::new(after.clone()))
                .map_err(StoreError::Encode)
                .map_err(refused)?;
            (None, text)
        };
        let change = Replacement {
            file: path,
            before,
            after: Some(after),
        };
        undo.push(change.reversed());
        changes.push(change);
    }
    undo.reverse();
    Ok(Batch { key, changes, undo })
}

pub(super) fn affected(batch: &Batch) -> impl Iterator<Item = &str> {
    batch
        .changes
        .iter()
        .filter(|change| {
            change.after.is_some()
                && change
                    .file
                    .parent()
                    .and_then(Path::file_name)
                    .is_some_and(|dir| dir == "matters" || dir == "shared")
        })
        .filter_map(|change| change.file.file_stem()?.to_str())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::book::{Book, NewMatter, add};

    #[test]
    fn new_find_is_private_and_undo_removes_just_its_live_file() {
        let actor = PersonId("test-owner".into());
        let find = Find {
            id: "voice-test".into(),
            person: actor.clone(),
            text: "invented transcription".into(),
            source: "https://voice.invalid/a".into(),
            found_at: 42,
            meeting: None,
            answer: None,
        };
        let edit = Edit {
            finds: vec![FindChange::New(find)],
            ..Edit::default()
        };
        let root = Path::new("/test");
        let batch = plan(key(&actor, 1), root, &actor, &edit, &[], &[]).unwrap();
        let change = &batch.changes[0];
        assert_eq!(
            change.file,
            Path::new("private/test-owner/finds/voice-test.md")
        );
        assert_eq!(change.before, None);
        assert!(
            change
                .after
                .as_ref()
                .unwrap()
                .contains("https://voice.invalid/a")
        );
        assert_eq!(batch.undo, vec![change.reversed()]);
        assert_eq!(affected(&batch).count(), 0);
        let other = PersonId("test-other".into());
        assert!(plan(key(&other, 1), root, &other, &edit, &[], &[]).is_err());
    }

    #[test]
    fn placement_depends_on_viewers_and_watcher_only() {
        let anna = PersonId("anna".into());
        let boris = PersonId("boris".into());
        let mut edit = add(
            &Book::default(),
            &anna,
            "case".into(),
            NewMatter {
                title: "Invented".into(),
                ..NewMatter::default()
            },
        )
        .unwrap();
        let matter = &edit.matters[0].1;
        assert_eq!(
            matter_folder(matter).unwrap(),
            Path::new("private/anna/matters")
        );
        assert!(private(&PersonId("../boris".into())).is_err());
        assert_eq!(owner(&anna, &edit).unwrap(), &anna);
        let batch = plan(key(&anna, 1), Path::new("/test"), &anna, &edit, &[], &[]).unwrap();
        assert_ne!(batch.key, key(&boris, 1));
        assert_eq!(affected(&batch).collect::<Vec<_>>(), ["case"]);
        assert_eq!(batch.changes[0].before, None);
        assert!(batch.undo[0].after.as_ref().unwrap().contains("dropped"));
        edit.matters[0].1.viewers.insert(boris);
        assert_eq!(
            matter_folder(&edit.matters[0].1).unwrap(),
            Path::new("shared")
        );
    }
}
