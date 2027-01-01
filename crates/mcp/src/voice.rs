//! Keep an original in its owner's vault before sending it for transcription.

use crate::book::{Book, Edit, Find, FindChange, Refusal};
pub use crate::files::recordings::Upload;
use crate::files::{Files, recordings::read_recording};
use exmanager_core::{Millis, people::PersonId};
use sha2::{Digest, Sha256};
use url::Url;
use voice_messages::{Settings, TranscriptionError, transcribe};

pub enum Destination<'a> {
    Find { chat: Option<&'a str> },
    Transcript,
}

pub enum Intake {
    Done,
    Transcript(String),
    OriginalKept(TranscriptionError),
}

fn source_id(source: &str) -> Result<String, Refusal> {
    let valid = !source.contains(|c: char| c.is_whitespace() || c.is_control() || c == '\\')
        && Url::parse(source).is_ok_and(|url| {
            matches!(url.scheme(), "http" | "https")
                && url.host().is_some()
                && url.username().is_empty()
                && url.password().is_none()
        });
    if !valid {
        return Err(Refusal::Invalid(
            "source must be an HTTP(S) link without credentials".into(),
        ));
    }
    // Hash the exact source, not a local filename or the audio bytes.
    Ok(format!("voice-{:x}", Sha256::digest(source.as_bytes())))
}

fn has_source(book: &Book, person: &PersonId, source: &str) -> bool {
    book.finds
        .iter()
        .any(|find| &find.person == person && find.source == source)
}

fn transcribed(
    book: &Book,
    person: &PersonId,
    source: &str,
    id: String,
    text: String,
    now: Millis,
) -> Edit {
    if has_source(book, person, source) {
        return Edit::default();
    }
    Edit {
        finds: vec![FindChange::New(Find {
            id,
            person: person.clone(),
            text,
            source: source.to_owned(),
            found_at: now,
            meeting: None,
            answer: None,
        })],
        ..Edit::default()
    }
}

/// For a trusted local importer that has already resolved the vault owner and
/// is authorized to send their recording to the configured transcription service.
pub async fn intake(
    files: &Files,
    person: &PersonId,
    source: &str,
    destination: Destination<'_>,
    upload: Option<Upload<'_>>,
    settings: &Settings,
) -> Result<Intake, Refusal> {
    let id = source_id(source)?;
    let chat = match destination {
        Destination::Find { chat } => chat,
        Destination::Transcript => None,
    };
    let audio = {
        let opened = files.load(person)?;
        if let Some(chat) = chat {
            let chats = opened.chats()?;
            if chats.reads(chat) != Some(true) || chats.taken(chat, source) {
                return Ok(Intake::Done);
            }
        }
        if matches!(destination, Destination::Find { .. })
            && has_source(&opened.book, person, source)
        {
            return Ok(Intake::Done);
        }
        let path = opened.keep_recording(&id, source, upload, settings.largest_file)?;
        read_recording(&path, settings.largest_file)?
    };
    // Never hold the book lock while waiting for an external service. The
    // client reports empty responses as errors, so they cannot reach the book.
    let text = match transcribe(settings, &audio, "recording.ogg", None).await {
        Ok(text) => text,
        Err(error) => return Ok(Intake::OriginalKept(error)),
    };
    if matches!(destination, Destination::Transcript) {
        return Ok(Intake::Transcript(text));
    }
    let mut opened = files.load(person)?;
    let chats = if let Some(chat) = chat {
        let chats = opened.chats()?;
        if chats.reads(chat) != Some(true) || chats.taken(chat, source) {
            return Ok(Intake::Done);
        }
        Some((chat, chats))
    } else {
        None
    };
    // A concurrent retry may have finished while we were transcribing.
    let edit = transcribed(
        &opened.book,
        person,
        source,
        id,
        text,
        chrono::Utc::now().timestamp_millis(),
    );
    opened.write(&edit)?;
    if let Some((chat, mut chats)) = chats {
        chats.take(chat, source);
        opened.keep_chats(&chats)?;
    }
    Ok(Intake::Done)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_keys_are_flat_and_based_on_the_exact_link() {
        let source = "https://voice.invalid/a?b=c";
        let id = source_id(source).unwrap();
        assert_eq!(id, source_id(source).unwrap());
        assert_ne!(id, source_id("https://voice.invalid/a?b=d").unwrap());
        assert_eq!(id.len(), "voice-".len() + 64);
        assert!(id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-'));
        for bad in [
            "../voice",
            "file:///voice",
            "https://voice.invalid/a b",
            "https://user:pass@voice.invalid/a",
        ] {
            assert!(source_id(bad).is_err());
        }
    }

    #[test]
    fn a_transcript_adds_only_one_find_and_does_not_reset_an_answer() {
        let person = PersonId("test-owner".into());
        let other = PersonId("test-other".into());
        let source = "https://voice.invalid/a";
        let make = |book: &Book, person: &PersonId| {
            transcribed(book, person, source, "voice-id".into(), "words".into(), 42)
        };
        let mut book = Book::default();
        let edit = make(&book, &person);
        assert!(edit.matters.is_empty());
        crate::book::apply(&mut book, &edit);
        assert_eq!(book.finds[0].person, person);
        assert_eq!(book.finds[0].source, source);
        assert_eq!(book.finds[0].found_at, 42);
        assert_eq!(book.finds[0].answer, None);
        book.finds[0].answer = Some(false);
        assert!(has_source(&book, &person, source));
        assert!(!has_source(&book, &other, source));
        assert_eq!(make(&book, &person), Edit::default());
        assert_eq!(make(&book, &other).finds.len(), 1);
    }
}
