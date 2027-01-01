use super::*;

pub(crate) fn person(id: &str) -> PersonId {
    PersonId(id.into())
}

pub(crate) fn matter(id: &str, watcher: &str, within: Option<&str>) -> Matter {
    let mut matter = fresh(
        &person(watcher),
        id.into(),
        format!("title of {id}"),
        within.map(|id| MatterId(id.into())),
    );
    matter.source = Some(format!("source of {id}"));
    matter
}

/// Anna has a private tree, Boris a private one, and one matter is shared.
pub(crate) fn two_people() -> Book {
    let mut shared = matter("shared", "anna", None);
    shared.viewers.insert(person("boris"));
    Book {
        directory: Directory::default(),
        matters: vec![
            matter("a-top", "anna", None),
            matter("a-sub", "anna", Some("a-top")),
            matter("b-top", "boris", None),
            shared,
        ],
        finds: vec![Find {
            id: "f1".into(),
            person: person("anna"),
            text: "Call the plumber".into(),
            source: "chat 1".into(),
            found_at: 5,
            meeting: None,
            answer: None,
        }],
    }
}

fn applied(book: &Book, edit: &Edit) -> Book {
    let mut book = book.clone();
    apply(&mut book, edit);
    book
}

#[test]
fn a_hidden_matter_is_refused_like_a_missing_one() {
    let book = two_people();
    let boris = person("boris");
    let hidden = |id: &str| {
        change(&book, &boris, id, Change::default())
            .unwrap_err()
            .to_string()
    };
    assert_eq!(
        hidden("a-top"),
        hidden("nothing").replace("nothing", "a-top")
    );
    assert_eq!(
        split(&book, &boris, "a-sub", vec![("x".into(), "Step".into())]),
        Err(Refusal::NotFound("a-sub".into()))
    );
    let into_hidden = NewMatter {
        title: "Mine".into(),
        within: Some("a-top".into()),
        ..NewMatter::default()
    };
    assert_eq!(
        add(&book, &boris, "x".into(), into_hidden),
        Err(Refusal::NotFound("a-top".into()))
    );
}

#[test]
fn wait_edits_validate_matter_targets_without_revealing_hidden_ones() {
    let book = two_people();
    let boris = person("boris");
    let for_matter = |id: &str| vec![Wait::Matter(MatterId(id.into()))];
    for id in ["a-top", "missing"] {
        let waits = for_matter(id);
        assert!(matches!(
            validate_waits(&book, &boris, &waits),
            Err(Refusal::NotFound(_))
        ));
    }
    let waits = vec![
        Wait::Matter(MatterId("shared".into())),
        Wait::Until(42),
        Wait::AnswerFrom(boris.clone()),
    ];
    let edit = change(
        &book,
        &boris,
        "b-top",
        Change {
            waits_for: Some(waits.clone()),
            ..Change::default()
        },
    )
    .unwrap();
    let booked = applied(&book, &edit);
    let unchanged = change(&booked, &boris, "b-top", Change::default()).unwrap();
    assert_eq!(unchanged.matters[0].1.waits_for, waits);
    let cleared = change(
        &booked,
        &boris,
        "b-top",
        Change {
            waits_for: Some(vec![]),
            ..Change::default()
        },
    )
    .unwrap();
    assert!(cleared.matters[0].1.waits_for.is_empty());
}

#[test]
fn a_new_matter_is_private_to_its_author() {
    let book = two_people();
    let new = NewMatter {
        title: " Buy paint ".into(),
        within: Some("shared".into()),
        ..NewMatter::default()
    };
    let edit = add(&book, &person("boris"), "n1".into(), new).unwrap();
    let (_, matter) = &edit.matters[0];
    assert_eq!(matter.title, "Buy paint");
    assert_eq!(matter.watcher, person("boris"));
    assert!(matter.viewers.is_empty());
    assert_eq!(matter.within, Some(MatterId("shared".into())));
}

#[test]
fn a_viewer_takes_a_free_matter_and_release_gives_it_back() {
    let book = two_people();
    let boris = person("boris");
    let anna = person("anna");
    // Anna needs the shared matter herself, so it is free for Boris.
    assert_eq!(holding(&book.matters[3], &boris), Holding::Free);
    let edit = take(&book, &boris, "shared", Take::Hold).unwrap();
    let held = &edit.matters[0].1;
    assert_eq!(held.doer, Party::Person(boris.clone()));
    assert_eq!(held.watcher, anna);

    let mut now = book.clone();
    apply(&mut now, &edit);
    // Holding it again changes nothing, and Anna is refused naming the holder.
    assert_eq!(
        take(&now, &boris, "shared", Take::Hold),
        Ok(Edit::default())
    );
    assert_eq!(
        take(&now, &anna, "shared", Take::Hold)
            .unwrap_err()
            .to_string(),
        "boris holds this matter"
    );
    assert_eq!(
        take(&book, &boris, "a-top", Take::Hold),
        Err(Refusal::NotFound("a-top".into()))
    );

    assert_eq!(
        undo(&now, &edit).unwrap().matters[0].1,
        book.matters[3].clone()
    );
    let released = take(&now, &boris, "shared", Take::Release).unwrap();
    assert_eq!(released.matters[0].1.doer, Party::Person(anna.clone()));
    assert_eq!(
        take(&book, &boris, "shared", Take::Release)
            .unwrap_err()
            .to_string(),
        "anna holds this matter"
    );
}

#[test]
fn only_the_watcher_hands_a_matter_to_somebody_who_sees_it() {
    let book = two_people();
    let anna = person("anna");
    let boris = person("boris");
    let handed = take(&book, &anna, "shared", Take::HandTo(boris.clone())).unwrap();
    assert_eq!(handed.matters[0].1.doer, Party::Person(boris.clone()));
    assert!(matches!(
        take(&book, &boris, "shared", Take::HandTo(anna.clone())),
        Err(Refusal::NotAllowed(_))
    ));
    assert_eq!(
        take(&book, &anna, "shared", Take::HandTo(person("clara")))
            .unwrap_err()
            .to_string(),
        "clara does not see this matter; share it first?"
    );
    let mut promised = matter("promised", "boris", None);
    promised.needed_by = Party::Person(anna.clone());
    use exmanager_core::people::GroupId;
    assert_eq!(holding(&promised, &boris), Holding::Mine);
    assert_eq!(holding(&promised, &anna), Holding::Theirs(boris.clone()));
    promised.doer = Party::Group(GroupId("pair".into()));
    assert_eq!(holding(&promised, &boris), Holding::Free);
}

#[test]
fn only_the_watcher_shares_and_a_viewer_may_still_change_the_title() {
    let book = two_people();
    let share = Change {
        share_with: vec![person("clara")],
        ..Change::default()
    };
    assert!(matches!(
        change(&book, &person("boris"), "shared", share.clone()),
        Err(Refusal::NotAllowed(_))
    ));
    let edit = change(&book, &person("anna"), "shared", share).unwrap();
    assert!(edit.matters[0].1.viewers.contains(&person("clara")));
    let rename = Change {
        title: Some("Move the office".into()),
        ..Change::default()
    };
    let edit = change(&book, &person("boris"), "shared", rename).unwrap();
    assert_eq!(edit.matters[0].1.title, "Move the office");
}

#[test]
fn a_matter_does_not_move_into_its_own_subtree() {
    let book = two_people();
    let anna = person("anna");
    let into = |target: &str| Change {
        within: Some(Some(target.into())),
        ..Change::default()
    };
    assert!(matches!(
        change(&book, &anna, "a-top", into("a-sub")),
        Err(Refusal::Invalid(_))
    ));
    assert!(matches!(
        change(&book, &anna, "a-top", into("a-top")),
        Err(Refusal::Invalid(_))
    ));
    let edit = change(&book, &anna, "a-top", into("shared")).unwrap();
    assert_eq!(edit.matters[0].1.within, Some(MatterId("shared".into())));
    let top = Change {
        within: Some(None),
        ..Change::default()
    };
    assert_eq!(
        change(&book, &anna, "a-sub", top).unwrap().matters[0]
            .1
            .within,
        None
    );
}

#[test]
fn a_hidden_parent_does_not_change_the_answer_to_a_move() {
    let mut book = two_people();
    let anna = person("anna");
    book.matters[0].within = Some(MatterId("b-top".into()));
    book.matters[2].within = Some(MatterId("shared".into()));
    let into = Change {
        within: Some(Some("a-top".into())),
        ..Change::default()
    };
    let with_hidden = change(&book, &anna, "shared", into.clone()).unwrap();
    book.matters.remove(2);
    assert_eq!(change(&book, &anna, "shared", into), Ok(with_hidden));
}

#[test]
fn closing_with_open_sub_matters_warns_only_about_visible_ones() {
    let mut book = two_people();
    book.matters
        .push(matter("b-in-shared", "boris", Some("shared")));
    let close = Change {
        state: Some(State::Done),
        ..Change::default()
    };
    let edit = change(&book, &person("anna"), "shared", close.clone()).unwrap();
    assert!(edit.warnings.is_empty());
    let edit = change(&book, &person("anna"), "a-top", close).unwrap();
    assert_eq!(
        edit.warnings,
        vec!["closed with open sub-matters: title of a-sub"]
    );
    assert_eq!(edit.matters[0].1.state, State::Done);
}

#[test]
fn split_makes_private_steps_within_the_matter() {
    let book = two_people();
    let steps = vec![
        ("s1".into(), "Measure".into()),
        ("s2".into(), "Order".into()),
    ];
    let edit = split(&book, &person("boris"), "shared", steps).unwrap();
    assert_eq!(edit.matters.len(), 2);
    for (before, step) in &edit.matters {
        assert!(before.is_none());
        assert_eq!(step.within, Some(MatterId("shared".into())));
        assert_eq!(step.watcher, person("boris"));
        assert!(step.viewers.is_empty());
    }
}

#[test]
fn a_yes_to_a_find_makes_a_matter_and_a_repeat_changes_nothing() {
    let book = two_people();
    let anna = person("anna");
    assert_eq!(waiting_finds(&book, &anna).len(), 1);
    assert!(waiting_finds(&book, &person("boris")).is_empty());
    assert_eq!(
        answer_find(&book, &person("boris"), "f1", true, "m".into()),
        Err(Refusal::NotFound("f1".into()))
    );
    let edit = answer_find(&book, &anna, "f1", true, "m".into()).unwrap();
    let book = applied(&book, &edit);
    assert_eq!(edit.matters[0].1.source.as_deref(), Some("chat 1"));
    assert!(waiting_finds(&book, &anna).is_empty());
    assert_eq!(
        answer_find(&book, &anna, "f1", true, "m2".into()),
        Ok(Edit::default())
    );
    assert!(answer_find(&book, &anna, "f1", false, "m2".into()).is_err());
}

#[test]
fn undo_restores_the_records_unless_somebody_changed_them_since() {
    let book = two_people();
    let rename = |title: &str| Change {
        title: Some(title.into()),
        ..Change::default()
    };
    let first = change(&book, &person("anna"), "shared", rename("One")).unwrap();
    let after_first = applied(&book, &first);
    let back = undo(&after_first, &first).unwrap();
    assert_eq!(applied(&after_first, &back), book);

    let second = change(&after_first, &person("boris"), "shared", rename("Two")).unwrap();
    let after_second = applied(&after_first, &second);
    assert!(undo(&after_second, &first).is_err());
}

#[test]
fn undoing_a_new_matter_drops_it_instead_of_deleting() {
    let book = two_people();
    let new = NewMatter {
        title: "Temp".into(),
        ..NewMatter::default()
    };
    let edit = add(&book, &person("anna"), "n".into(), new).unwrap();
    let book = applied(&book, &edit);
    let book = applied(&book, &undo(&book, &edit).unwrap());
    let dropped = book.matters.iter().find(|m| m.id.0 == "n").unwrap();
    assert_eq!(dropped.state, State::Dropped);
}
