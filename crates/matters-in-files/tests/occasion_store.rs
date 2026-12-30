use exmanager_core::matters::MatterId;
use exmanager_core::occasions::{AgentId, CLAIM_TTL_MS, Decision, Occasion, Standing};
use exmanager_core::people::PersonId;
use matters_in_files::{OccasionStore, StoreError};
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
    let occasion = occasion(0);

    for round in 0..40 {
        let barrier = Arc::new(Barrier::new(2));
        let workers = ["thread-a", "thread-b"].map(|name| {
            let store = Arc::clone(&store);
            let barrier = Arc::clone(&barrier);
            let occasion = occasion.clone();
            let agent = agent(name);
            thread::spawn(move || {
                barrier.wait();
                matches!(
                    store.claim(&occasion, &agent, round as i64).unwrap(),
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
        assert!(store.undo_last().unwrap());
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
    let occasion = occasion(0);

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
        assert!(OccasionStore::new(folder.path()).undo_last().unwrap());
    }

    assert_eq!(
        OccasionStore::new(folder.path()).read(&occasion).unwrap(),
        None
    );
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
            .unwrap(),
        Decision::Leave(Standing::Claimed { by, at })
            if by == agent("crasher") && at == 1_000
    ));
    assert!(matches!(
        store
            .claim(&occasion, &rescuer, 1_000 + CLAIM_TTL_MS)
            .unwrap(),
        Decision::Speak(Standing::Claimed { by, at })
            if by == agent("rescuer") && at == 1_000 + CLAIM_TTL_MS
    ));
}

#[test]
fn said_persists_text_and_answer_and_shares_the_folder_undo() {
    let folder = tempdir().unwrap();
    let store = OccasionStore::new(folder.path());
    let occasion = occasion(900);
    let dot = agent("dot");

    assert!(matches!(
        store.claim(&occasion, &dot, 7).unwrap(),
        Decision::Speak(_)
    ));
    store
        .said(
            &occasion,
            &dot,
            &PersonId("invented-person".into()),
            "Invented message",
            Some("Invented answer".into()),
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
        store.said(
            &occasion,
            &agent("other"),
            &PersonId("invented-person".into()),
            "overwriting",
            None,
        ),
        Err(StoreError::NotClaimed(_))
    ));

    // The occasion uses the same reversible journal as matters: undoing the
    // latest `said` returns the claim instead of deleting its file.
    assert!(store.undo_last().unwrap());
    assert!(matches!(
        store.read(&occasion).unwrap(),
        Some(Standing::Claimed { by, at }) if by == dot && at == 7
    ));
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
        let decision = store.claim(&crash_occasion(), &agent, 1_000).unwrap();
        if matches!(decision, Decision::Speak(_)) {
            println!("OCCASION_SPEAK");
        }
        std::process::abort();
    }

    let round = env::var("OCCASION_ROUND").unwrap().parse::<i64>().unwrap();
    let decision = store.claim(&occasion(0), &agent, round).unwrap();
    if matches!(decision, Decision::Speak(_)) {
        println!("OCCASION_SPEAK");
    }
}
