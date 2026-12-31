use exmanager_core::matters::{Matter, MatterId, Party, State};
use exmanager_core::people::{GroupId, PersonId};
use matters_in_files::{Document, Store, StoreError};
use std::fs;

fn case_matter() -> Matter {
    Matter {
        id: MatterId("case-7".into()),
        title: "First result".into(),
        within: Some(MatterId("old-parent".into())),
        doer: Party::Group(GroupId("team".into())),
        needed_by: Party::Person(PersonId("recipient".into())),
        watcher: PersonId("watcher".into()),
        viewers: Default::default(),
        due: None,
        source: None,
        state: State::Open,
        herder: None,
        waits_for: vec![],
    }
}

#[test]
fn hand_edits_conflict_then_survive_a_move_and_a_persistent_undo() {
    let folder = tempfile::tempdir().unwrap();
    let store = Store::<Matter>::new(folder.path());
    let matter = case_matter();
    store.create(&Document::new(matter.clone())).unwrap();
    let path = folder.path().join("case-7.md");
    let original = fs::read_to_string(&path).unwrap();
    let stale_load = store.load().unwrap();
    assert_eq!(stale_load.records[0].document().record, matter);
    assert!(matches!(
        store.create(&Document::new(matter.clone())),
        Err(StoreError::Conflict(_))
    ));

    let bad_path = folder.path().join("broken.md");
    fs::write(&bad_path, "---\nid: broken\n").unwrap();
    let body = "\n## Goal\n\nHand-written decisions and next step.  \n";
    let handwritten = original.replacen(
        "\n---\n",
        &format!("\ncustom: [keep, this]\n---\n{body}"),
        1,
    );
    fs::write(&path, &handwritten).unwrap();
    assert!(matches!(store.undo_last(), Err(StoreError::Conflict(_))));

    let mut moved = matter;
    moved.within = Some(MatterId("new-parent".into()));
    assert!(matches!(
        store.update(&stale_load.records[0], moved.clone()),
        Err(StoreError::Conflict(_))
    ));
    assert_eq!(fs::read_to_string(&path).unwrap(), handwritten);

    let current = store.load().unwrap();
    assert_eq!(current.records.len(), 1);
    assert_eq!(current.issues.len(), 1);
    assert_eq!(current.issues[0].path, bad_path);
    assert!(current.issues[0].error.to_string().contains("line 3"));
    store.update(&current.records[0], moved.clone()).unwrap();
    let rewritten = store.load().unwrap();
    assert_eq!(rewritten.records[0].document().record, moved);
    assert_eq!(rewritten.records[0].document().body, body);
    assert!(fs::read_to_string(&path).unwrap().contains("custom:"));
    assert!(!folder.path().join("new-parent").exists());

    let reopened = Store::<Matter>::new(folder.path());
    assert!(reopened.undo_last().unwrap().applied);
    assert_eq!(fs::read_to_string(&path).unwrap(), handwritten);

    // Creating a record is also reversible.
    let mut extra = moved;
    extra.id = MatterId("case-8".into());
    reopened.create(&Document::new(extra)).unwrap();
    assert!(reopened.undo_last().unwrap().applied);
    assert!(!folder.path().join("case-8.md").exists());
}

#[test]
fn hand_edited_pending_change_is_reported_and_all_writes_resume() {
    let folder = tempfile::tempdir().unwrap();
    let store = Store::<Matter>::new(folder.path());
    let matter = case_matter();
    store.create(&Document::new(matter.clone())).unwrap();
    let path = folder.path().join("case-7.md");
    let before = fs::read_to_string(&path).unwrap();

    // A crash left this prepared change behind, and while the program was
    // down a person edited the file by hand, so neither side applies.
    let after = before.replacen("First result", "Prepared while down", 1);
    let pending = serde_json::json!({"file": "case-7.md", "before": before, "after": after});
    let history = folder.path().join(".history");
    fs::write(history.join("pending.json"), pending.to_string()).unwrap();
    let handwritten = before.replacen("First result", "Handwritten while down", 1);
    fs::write(&path, &handwritten).unwrap();

    // The next write goes through, keeps the hand edit, and reports the file.
    let mut extra = matter.clone();
    extra.id = MatterId("case-8".into());
    let committed = store.create(&Document::new(extra.clone())).unwrap();
    let set_aside = committed.set_aside.expect("the hand edit is reported");
    assert_eq!(set_aside.file, path);
    assert!(set_aside.kept_at.starts_with(&history));
    assert_eq!(fs::read_to_string(&path).unwrap(), handwritten);

    // The interrupted change stays readable in .history, nothing blocks.
    assert!(!history.join("pending.json").exists());
    let kept: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&set_aside.kept_at).unwrap()).unwrap();
    assert_eq!(kept, pending);

    // Later writes carry no recovery report, and undo still works.
    let mut another = extra;
    another.id = MatterId("case-9".into());
    let committed = store.create(&Document::new(another)).unwrap();
    assert_eq!(committed.set_aside, None);
    assert!(store.undo_last().unwrap().applied);
    assert!(!folder.path().join("case-9.md").exists());
}

#[test]
fn load_reports_set_aside_and_undo_does_not_apply_it() {
    let folder = tempfile::tempdir().unwrap();
    let store = Store::<Matter>::new(folder.path());
    store.create(&Document::new(case_matter())).unwrap();
    store
        .create(&Document::new(Matter {
            id: MatterId("unrelated".into()),
            ..case_matter()
        }))
        .unwrap();
    let path = folder.path().join("case-7.md");
    let before = fs::read_to_string(&path).unwrap();
    let after = before.replace("First result", "Interrupted result");
    let pending = serde_json::json!({"file": "case-7.md", "before": before, "after": after});
    fs::write(
        folder.path().join(".history/pending.json"),
        pending.to_string(),
    )
    .unwrap();
    fs::write(&path, after.replace("Interrupted result", "Hand edit")).unwrap();

    let load = store.load().unwrap();
    let report = load.set_aside.unwrap();
    assert_eq!(report.file, path);
    assert_eq!(report.kept_at.file_name().unwrap(), "3.set-aside.json");
    assert!(store.undo_last().unwrap().applied);
    assert!(!folder.path().join("unrelated.md").exists());
    // Later successful changes can be undone, but the interrupted one cannot.
    store
        .create(&Document::new(Matter {
            id: MatterId("later".into()),
            ..case_matter()
        }))
        .unwrap();
    assert!(store.undo_last().unwrap().applied);
    assert!(fs::read_to_string(path).unwrap().contains("Hand edit"));
}
