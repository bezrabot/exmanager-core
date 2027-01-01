use exmanager_core::matters::{Matter, MatterId, Party, State};
use exmanager_core::occasions::{AgentId, CLAIM_TTL_MS, Decision, Occasion, Standing};
use exmanager_core::people::PersonId;
use matters_in_files::{Document, OccasionStore, Store, StoreError};
use std::env;
use std::process::{Command, Stdio};
use std::sync::{Arc, Barrier};
use std::thread;
use tempfile::tempdir;

fn occasion(number: usize) -> Occasion {
    Occasion {
        matter: MatterId(format!("invented-matter-{number}")),
        reason: "invented-reason".into(),
    }
}

fn agent(id: &str) -> AgentId {
    AgentId(id.into())
}

#[test]
fn two_threads_have_exactly_one_speaker_for_the_same_occasion() {
    let folder = tempdir().unwrap();
    let store = Arc::new(OccasionStore::new(folder.path()));
    for round in 0..40 {
        let barrier = Arc::new(Barrier::new(2));
        let workers = ["thread-a", "thread-b"].map(|name| {
            let store = Arc::clone(&store);
            let barrier = Arc::clone(&barrier);
            let occasion = occasion(round);
            let agent = agent(name);
            thread::spawn(move || {
                barrier.wait();
                matches!(
                    store.claim(&occasion, &agent, round as i64).unwrap().value,
                    Decision::Speak(_)
                )
            })
        });
        let speakers = workers
            .into_iter()
            .map(|worker| worker.join().unwrap())
            .filter(|spoke| *spoke)
            .count();
        assert_eq!(speakers, 1, "round {round}");
    }
}

#[test]
fn two_processes_have_exactly_one_speaker_for_the_same_occasion() {
    if env::var_os("OCCASION_PROCESS_WORKER").is_some() {
        process_claim_worker();
        return;
    }

    let folder = tempdir().unwrap();
    let executable = env::current_exe().unwrap();
    let store = OccasionStore::new(folder.path());

    for round in 0..30 {
        let mut children = Vec::new();
        for name in ["process-a", "process-b"] {
            children.push(
                Command::new(&executable)
                    .arg("--exact")
                    .arg("two_processes_have_exactly_one_speaker_for_the_same_occasion")
                    .arg("--nocapture")
                    .env("OCCASION_PROCESS_WORKER", "1")
                    .env("OCCASION_FOLDER", folder.path())
                    .env("OCCASION_AGENT", name)
                    .env("OCCASION_ROUND", round.to_string())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .unwrap(),
            );
        }

        let mut speakers = 0;
        for child in children {
            let output = child.wait_with_output().unwrap();
            assert!(output.status.success(), "{output:?}");
            speakers += String::from_utf8_lossy(&output.stdout)
                .matches("OCCASION_SPEAK")
                .count();
        }
        assert_eq!(speakers, 1, "round {round}");
        assert!(matches!(
            store.read(&occasion(round)).unwrap(),
            Some(Standing::Claimed { .. })
        ));
    }
}

#[test]
fn a_process_crash_after_claim_frees_the_occasion_at_the_ttl() {
    if env::var_os("OCCASION_CRASH_WORKER").is_some() {
        process_claim_worker();
        return;
    }

    let folder = tempdir().unwrap();
    let executable = env::current_exe().unwrap();
    let child = Command::new(executable)
        .arg("--exact")
        .arg("a_process_crash_after_claim_frees_the_occasion_at_the_ttl")
        .arg("--nocapture")
        .env("OCCASION_CRASH_WORKER", "1")
        .env("OCCASION_FOLDER", folder.path())
        .env("OCCASION_AGENT", "crasher")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    assert!(!child.wait_with_output().unwrap().status.success());

    let store = OccasionStore::new(folder.path());
    let occasion = crash_occasion();
    let rescuer = agent("rescuer");
    assert!(matches!(
        store
            .claim(&occasion, &rescuer, 1_000 + CLAIM_TTL_MS - 1)
            .unwrap().value,
        Decision::Leave(Standing::Claimed { by, at })
            if by == agent("crasher") && at == 1_000
    ));
    assert!(matches!(
        store
            .claim(&occasion, &rescuer, 1_000 + CLAIM_TTL_MS)
            .unwrap().value,
        Decision::Speak(Standing::Claimed { by, at })
            if by == agent("rescuer") && at == 1_000 + CLAIM_TTL_MS
    ));
}

#[test]
fn said_persists_text_and_late_answer_and_never_shares_undo() {
    let folder = tempdir().unwrap();
    let store = OccasionStore::new(folder.path());
    let occasion = occasion(900);
    let dot = agent("dot");

    // Record change precedes the occasion claim and message.
    let records = Store::<Matter>::new(folder.path());
    let record = Matter {
        id: MatterId("invented-record-undo".into()),
        title: "Invented title".into(),
        within: None,
        doer: Party::Person(PersonId("invented-doer".into())),
        needed_by: Party::Person(PersonId("invented-recipient".into())),
        watcher: PersonId("invented-watcher".into()),
        viewers: Default::default(),
        due: None,
        source: None,
        state: State::Open,
        herder: None,
        waits_for: vec![],
    };
    records.create(&Document::new(record)).unwrap();

    assert!(matches!(
        store.claim(&occasion, &dot, 7).unwrap().value,
        Decision::Speak(_)
    ));
    store
        .said(
            &occasion,
            &dot,
            &PersonId("invented-person".into()),
            "Invented message",
            8,
        )
        .unwrap();
    assert_eq!(
        store.read(&occasion).unwrap(),
        Some(Standing::Said {
            by: dot.clone(),
            to: PersonId("invented-person".into()),
            text: "Invented message".into(),
            answer: None,
        })
    );
    store
        .answer(
            &occasion,
            &PersonId("invented-person".into()),
            "Invented answer",
        )
        .unwrap();
    assert_eq!(
        store.read(&occasion).unwrap(),
        Some(Standing::Said {
            by: dot.clone(),
            to: PersonId("invented-person".into()),
            text: "Invented message".into(),
            answer: Some("Invented answer".into()),
        })
    );
    assert!(matches!(
        store.answer(
            &occasion,
            &PersonId("invented-person".into()),
            "Second answer"
        ),
        Err(StoreError::AlreadyAnswered(_))
    ));
    assert!(matches!(
        store.said(
            &occasion,
            &agent("other"),
            &PersonId("invented-person".into()),
            "overwriting",
            9,
        ),
        Err(StoreError::NotClaimed(_))
    ));

    let recorded_occasions = store.records().unwrap().value;
    assert_eq!(recorded_occasions.len(), 1);
    assert_eq!(recorded_occasions[0].occasion, occasion);
    assert_eq!(recorded_occasions[0].said_at, Some(8));

    // Undo reaches the earlier record even after occasion writes.
    assert!(records.undo_last().unwrap().applied);
    assert!(!folder.path().join("invented-record-undo.md").exists());
    assert_eq!(
        store.read(&occasion).unwrap().unwrap(),
        Standing::Said {
            by: dot,
            to: PersonId("invented-person".into()),
            text: "Invented message".into(),
            answer: Some("Invented answer".into()),
        }
    );
}

fn crash_occasion() -> Occasion {
    Occasion {
        matter: MatterId("invented-matter-crash".into()),
        reason: "invented-reason-crash".into(),
    }
}

fn process_claim_worker() {
    let folder = env::var("OCCASION_FOLDER").unwrap();
    let agent = agent(&env::var("OCCASION_AGENT").unwrap());
    let store = OccasionStore::new(folder);
    if env::var_os("OCCASION_CRASH_WORKER").is_some() {
        let decision = store.claim(&crash_occasion(), &agent, 1_000).unwrap().value;
        if matches!(decision, Decision::Speak(_)) {
            println!("OCCASION_SPEAK");
        }
        std::process::abort();
    }

    let round = env::var("OCCASION_ROUND").unwrap().parse().unwrap();
    let decision = store.claim(&occasion(round), &agent, 0).unwrap().value;
    if matches!(decision, Decision::Speak(_)) {
        println!("OCCASION_SPEAK");
    }
}

#[test]
fn long_reason_claim_uses_a_bounded_filename_and_remains_readable_in_the_file() {
    let folder = tempdir().unwrap();
    let store = OccasionStore::new(folder.path());
    let long = Occasion {
        matter: MatterId("m".repeat(32)),
        reason: "повод".repeat(100),
    };
    assert!(matches!(
        store.claim(&long, &agent("dot"), 7).unwrap().value,
        Decision::Speak(_)
    ));
    let entries: Vec<_> = std::fs::read_dir(folder.path())
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let occasion_file = entries
        .iter()
        .find(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with(".occasion-")
        })
        .unwrap();
    assert!(occasion_file.file_name().to_string_lossy().len() < 100);
    let contents = std::fs::read_to_string(occasion_file.path()).unwrap();
    assert!(contents.contains(&long.matter.0));
    assert!(contents.contains(&long.reason));
}

#[test]
fn claiming_reports_a_change_set_aside_during_recovery() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join(".history")).unwrap();
    std::fs::write(dir.path().join("case.md"), "hand edit").unwrap();
    std::fs::write(
        dir.path().join(".history/pending.json"),
        r#"{"file":"case.md","before":"old","after":"prepared"}"#,
    )
    .unwrap();
    let result = OccasionStore::new(dir.path())
        .claim(&occasion(0), &agent("dot"), 7)
        .unwrap();
    assert!(matches!(result.value, Decision::Speak(_)));
    assert_eq!(result.set_aside.unwrap().file, dir.path().join("case.md"));
}
