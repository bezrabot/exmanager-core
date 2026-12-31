use super::*;
use exmanager_core::matters::{Matter, MatterId, Party, State, Wait};
use exmanager_core::people::{Address, Group, GroupId, Person, PersonId};

fn round_trip<T: Record + std::fmt::Debug + PartialEq>(record: T) {
    let document = Document::new(record);
    let text = record_to_text(&document).unwrap();
    assert!(text.starts_with("---\n"));
    let decoded = text_to_record::<T>(&text).unwrap();
    assert_eq!(decoded.record.id(), document.record.id());
    assert_eq!(decoded, document);
}

#[test]
fn matter_round_trip_preserves_every_field() {
    let mut matter = Matter {
        id: MatterId("matter:1".into()),
        title: "Result: \"ready\" \\ ✓\n---\r\n\0".into(),
        within: Some(MatterId("parent".into())),
        doer: Party::Person(PersonId("person,1".into())),
        needed_by: Party::Group(GroupId("group:2".into())),
        watcher: PersonId("watcher".into()),
        viewers: [PersonId("".into()), PersonId("viewer,2".into())].into(),
        due: Some(i64::MIN),
        source: Some("lines\n  with spaces\n".into()),
        state: State::Open,
        herder: None,
        waits_for: vec![
            Wait::Matter(MatterId("other,matter".into())),
            Wait::Until(i64::MAX),
            Wait::AnswerFrom(PersonId("person:1".into())),
        ],
    };
    for state in [State::Open, State::Done, State::Dropped] {
        matter.state = state;
        let document = Document::new(matter.clone());
        let decoded = text_to_record::<Matter>(&record_to_text(&document).unwrap()).unwrap();
        assert_eq!(decoded, document);
        matter.within = None;
        matter.due = None;
        matter.source = None;
        matter.viewers.clear();
        matter.waits_for.clear();
    }
}

#[test]
fn person_and_group_round_trip_preserves_every_field() {
    let person = Person {
        id: PersonId("007".into()),
        name: "Fictional record 🪁".into(),
        addresses: vec![
            Address {
                channel: "mock".into(),
                value: "case:1,2".into(),
            },
            Address {
                channel: "mock".into(),
                value: "".into(),
            },
        ],
    };
    let group = Group {
        id: GroupId("team".into()),
        name: "false".into(),
        within: Some(GroupId("parent".into())),
    };
    round_trip(person);
    round_trip(group);
}

#[test]
fn rewrite_keeps_unknown_fields_and_the_exact_markdown() {
    let text = "---\r\nid: team\r\nname: Old\r\nwithin: null\r\n\
                custom:\r\n  items: [1, null, yes]\r\n  detail: |-\r\n    text\r\n---\r\n\
                \r\n# Goal\r\n\r\nKeep `---` and trailing spaces.  \r\n---\nLast line";
    let body = "\r\n# Goal\r\n\r\nKeep `---` and trailing spaces.  \r\n---\nLast line";
    let mut document = text_to_record::<Group>(text).unwrap();
    assert_eq!(document.body, body);
    assert!(document.extra.contains_key("custom"));
    document.record.name = "New".into();
    let updated = record_to_text(&document).unwrap();
    assert!(updated.ends_with(body));
    assert_eq!(text_to_record::<Group>(&updated).unwrap(), document);
}

#[test]
fn malformed_front_matter_reports_its_source_line() {
    for (text, line) in [
        ("# No header\n", 1),
        ("---\nid: team\n", 3),
        ("---\nid: team\nname: Team\nwithin: [wrong]\n---\n", 4),
        (
            "---\nid: team\nname: Team\nwithin: null\nname: Duplicate\n---\n",
            5,
        ),
    ] {
        let error = text_to_record::<Group>(text).unwrap_err();
        assert_eq!(error.line, line, "{error}");
        assert!(error.to_string().contains(&format!("line {line}")));
    }
}
