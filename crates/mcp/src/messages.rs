//! Messages enter only through here: a chat the person allowed, each message
//! once. Nothing from a chat that is refused or not decided yet is stored or
//! reaches the model.

use crate::book::{Book, Edit, Find, FindChange, Refusal, find_visible};
use crate::files::{Files, Opened};
use exmanager_core::{Millis, people::PersonId};
use matters_in_files::batch::{read_json, write_json};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use url::Url;

mod model;
pub use model::ChatModel;
pub(crate) use model::unfenced;

/// One message as a connection delivers it; nothing else is read from a chat.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    pub chat: String,
    pub link: String,
    pub author: String,
    pub at: Millis,
    pub text: String,
    /// Optional attribution from a trusted connection, never from chat text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matter: Option<String>,
}

/// One chat of a person's list. Only that person decides what is read.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chat {
    pub id: String,
    /// Initial category for a discovered chat, then the person’s choice.
    pub category: String,
    /// `None` until the person decides; only `Some(true)` lets a message in.
    pub read: Option<bool>,
    /// Links of the messages already taken from this chat.
    pub taken: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pending: Vec<Message>,
}

/// One person's chat list. It lies in that person's vault and nowhere else.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chats {
    pub chats: Vec<Chat>,
    // This is private chat control history, not MCP's undo_last.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    undo: Option<ChatUndo>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct ChatUndo {
    id: String,
    previous: Option<Chat>,
}

pub(crate) const NEW_CATEGORY: &str = "Новые";

/// What a message from a chat may do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gate {
    Read,
    Refused,
    /// Not decided yet; `ask` is true for the one question due.
    Undecided {
        ask: bool,
    },
}

/// What happened to a message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// A later MCP pass will review the message.
    Queued,
    /// This many promises became finds.
    Found(usize),
    /// The model found no promise; the message is taken.
    Nothing,
    /// The same message was taken before.
    Taken,
    Refused,
    /// Nothing was stored; `ask` is true for the one question due.
    Undecided {
        ask: bool,
    },
}

/// The model behind promise finding: any OpenAI-compatible chat server.
pub trait PromiseFinder {
    /// The promises in one message, a short sentence each, none if there is none.
    fn find(&self, message: &Message) -> impl Future<Output = Result<Vec<String>, Refusal>> + Send;
}

/// The id of the first find of a message; later ones get `-1`, `-2`, … after it.
fn message_id(message: &Message) -> Result<String, Refusal> {
    let link = &message.link;
    let valid = !link.contains(|c: char| c.is_whitespace() || c.is_control() || c == '\\')
        && Url::parse(link).is_ok_and(|url| {
            matches!(url.scheme(), "http" | "https")
                && url.host().is_some()
                && url.username().is_empty()
                && url.password().is_none()
        });
    if message.chat.trim().is_empty() || message.text.trim().is_empty() || !valid {
        return Err(Refusal::Invalid(
            "a message needs a chat, a text and an HTTP(S) link without credentials".into(),
        ));
    }
    // Hash the exact link, so the same message always gets the same id.
    Ok(format!("msg-{:x}", Sha256::digest(link.as_bytes())))
}

/// One private find per promise, each with the message link as its source.
fn finds(person: &PersonId, id: &str, link: &str, promises: &[String], now: Millis) -> Edit {
    let finds = promises
        .iter()
        .map(|text| text.trim())
        .filter(|text| !text.is_empty())
        .enumerate()
        .map(|(number, text)| Find {
            id: if number == 0 {
                id.to_owned()
            } else {
                format!("{id}-{number}")
            },
            person: person.clone(),
            text: text.to_owned(),
            source: link.to_owned(),
            found_at: now,
            meeting: None,
            answer: None,
        })
        .map(FindChange::New)
        .collect();
    Edit {
        finds,
        ..Edit::default()
    }
}

/// A mark in the chat list, or the find itself after an interrupted delivery.
fn already_taken(book: &Book, chats: &Chats, person: &PersonId, chat: &str, link: &str) -> bool {
    chats.taken(chat, link)
        || book
            .finds
            .iter()
            .any(|find| find.person == *person && find.source == link)
}

impl Chats {
    fn entry(&mut self, chat: &str) -> &mut Chat {
        if let Some(index) = self.chats.iter().position(|known| known.id == chat) {
            return &mut self.chats[index];
        }
        self.chats.push(Chat {
            id: chat.to_owned(),
            ..Chat::default()
        });
        self.chats.last_mut().expect("the chat was just added")
    }

    /// What the person decided about a chat; `None` while it is not decided.
    pub fn reads(&self, chat: &str) -> Option<bool> {
        self.chats
            .iter()
            .find(|known| known.id == chat)
            .and_then(|known| known.read)
    }

    /// The gate for a message from this chat. A chat that is not in the list
    /// yet is added undecided: that is the one moment its question is due.
    pub fn gate(&mut self, chat: &str) -> Gate {
        match self.reads(chat) {
            Some(true) => Gate::Read,
            Some(false) => Gate::Refused,
            None if self.chats.iter().any(|known| known.id == chat) => {
                Gate::Undecided { ask: false }
            }
            None => {
                self.entry(chat).category = NEW_CATEGORY.to_owned();
                Gate::Undecided { ask: true }
            }
        }
    }

    pub fn decide(&mut self, chat: &str, read: bool, category: &str) -> Result<(), Refusal> {
        let category = category.trim();
        if category.is_empty() {
            return Err(Refusal::Invalid("a chat needs a category".into()));
        }
        let known = self.chats.iter().find(|known| known.id == chat);
        if known.is_some_and(|known| known.read == Some(read) && known.category == category) {
            return Ok(());
        }
        self.remember(chat);
        let entry = self.entry(chat);
        entry.read = Some(read);
        entry.category = category.to_owned();
        if !read {
            entry.pending.clear();
        }
        Ok(())
    }

    /// Take the chat and its marks out of the list; the next message asks again.
    pub fn forget(&mut self, chat: &str) {
        if self.chats.iter().any(|known| known.id == chat) {
            self.remember(chat);
            self.chats.retain(|known| known.id != chat);
        }
    }

    fn remember(&mut self, chat: &str) {
        let previous = self
            .chats
            .iter()
            .find(|known| known.id == chat)
            .map(|known| {
                Chat {
                    pending: vec![], // Undo never restores discarded content.
                    taken: known.taken.clone(),
                    id: known.id.clone(),
                    category: known.category.clone(),
                    read: known.read,
                }
            });
        self.undo = Some(ChatUndo {
            id: chat.to_owned(),
            previous,
        });
    }

    pub(crate) fn undo_control(&mut self) {
        let Some(undo) = self.undo.take() else { return };
        if let Some(previous) = undo.previous {
            let entry = self.entry(&undo.id);
            entry.read = previous.read;
            entry.category = previous.category;
            for mark in previous.taken {
                if !entry.taken.contains(&mark) {
                    entry.taken.push(mark);
                }
            }
            if entry.read != Some(true) {
                entry.pending.clear();
            }
        } else {
            self.chats.retain(|known| known.id != undo.id);
        }
    }

    pub(crate) fn can_undo_control(&self) -> bool {
        self.undo.is_some()
    }

    pub fn taken(&self, chat: &str, link: &str) -> bool {
        self.chats
            .iter()
            .any(|known| known.id == chat && known.taken.iter().any(|taken| taken == link))
    }

    /// Mark the message as taken; false when it already was.
    pub fn take(&mut self, chat: &str, link: &str) -> bool {
        if self.taken(chat, link) {
            return false;
        }
        let entry = self.entry(chat);
        entry.taken.push(link.to_owned());
        entry.pending.retain(|message| message.link != link);
        true
    }

    fn pending(&self) -> impl Iterator<Item = &Message> {
        self.chats
            .iter()
            .filter(|chat| chat.read == Some(true))
            .flat_map(|chat| &chat.pending)
    }

    fn enqueue(&mut self, message: &Message) -> bool {
        if self.reads(&message.chat) != Some(true)
            || self.taken(&message.chat, &message.link)
            || self.pending().any(|known| known.link == message.link)
        {
            return false;
        }
        self.entry(&message.chat).pending.push(message.clone());
        true
    }
}

impl Opened<'_> {
    pub(crate) fn chats(&self) -> Result<Chats, Refusal> {
        read_json(&self.vault()?.join("chats.json"))
            .map(|chats| chats.unwrap_or_default())
            .map_err(|error| Refusal::Invalid(format!("chat list is unavailable: {error}")))
    }

    pub(crate) fn pending_messages(&self) -> Result<Value, Refusal> {
        let chats = self.chats()?;
        let messages: Vec<_> = chats
            .pending()
            .take(20)
            .map(|message| {
                let matter = message
                    .matter
                    .as_deref()
                    .and_then(|id| find_visible(&self.book, self.person, id).ok())
                    .map(|matter| (&matter.watcher.0, &matter.id.0));
                json!({
                    "chat": message.chat, "link": message.link, "author": message.author,
                    "at": message.at, "text": message.text, "matter": matter,
                })
            })
            .collect();
        Ok(json!({ "person": self.person.0, "messages": messages }))
    }

    pub(crate) fn review_message(
        &mut self,
        link: &str,
        promises: &[String],
        now: Millis,
    ) -> Result<Value, Refusal> {
        let mut chats = self.chats()?;
        let Some(message) = chats
            .pending()
            .find(|message| message.link == link)
            .cloned()
        else {
            // The first pass may already have completed it, or consent was withdrawn.
            return Ok(json!({ "found": 0, "reviewed": false }));
        };
        let found = self.finish_message(&mut chats, &message, promises, now)?;
        Ok(json!({ "found": found, "reviewed": true }))
    }

    fn finish_message(
        &mut self,
        chats: &mut Chats,
        message: &Message,
        promises: &[String],
        now: Millis,
    ) -> Result<usize, Refusal> {
        if settled(self, chats, self.person, message)? {
            return Ok(0);
        }
        let id = message_id(message)?;
        let edit = finds(self.person, &id, &message.link, promises, now);
        let found = edit.finds.len();
        self.write(&edit)?;
        chats.take(&message.chat, &message.link);
        self.keep_chats(chats)?;
        Ok(found)
    }

    // shortcut: the whole list is rewritten for every message; split it per
    // chat when one person's list grows large.
    pub(crate) fn keep_chats(&self, chats: &Chats) -> Result<(), Refusal> {
        write_json(&self.vault()?.join("chats.json"), chats, true)
            .map_err(|error| Refusal::Invalid(format!("chat list is unavailable: {error}")))
    }
}

/// The person's chat list.
pub fn list(files: &Files, person: &PersonId) -> Result<Chats, Refusal> {
    files.load(person)?.chats()
}

/// The person alone decides what is read, without a model.
pub fn decide(
    files: &Files,
    person: &PersonId,
    chat: &str,
    read: bool,
    category: &str,
) -> Result<(), Refusal> {
    let opened = files.load(person)?;
    let mut chats = opened.chats()?;
    chats.decide(chat, read, category)?;
    opened.keep_chats(&chats)
}

pub fn forget(files: &Files, person: &PersonId, chat: &str) -> Result<(), Refusal> {
    let opened = files.load(person)?;
    let mut chats = opened.chats()?;
    chats.forget(chat);
    opened.keep_chats(&chats)
}

fn read_gate(
    opened: &Opened<'_>,
    chats: &mut Chats,
    chat: &str,
) -> Result<Option<Outcome>, Refusal> {
    Ok(match chats.gate(chat) {
        Gate::Read => None,
        Gate::Refused => Some(Outcome::Refused),
        Gate::Undecided { ask } => {
            if ask {
                opened.keep_chats(chats)?;
            }
            Some(Outcome::Undecided { ask })
        }
    })
}

/// Register the one private question, or check an approved source before fetching its body.
pub fn check(
    files: &Files,
    person: &PersonId,
    chat: &str,
    link: &str,
) -> Result<Option<Outcome>, Refusal> {
    let opened = files.load(person)?;
    let mut chats = opened.chats()?;
    if let Some(outcome) = read_gate(&opened, &mut chats, chat)? {
        return Ok(Some(outcome));
    }
    Ok(already_taken(&opened.book, &chats, person, chat, link).then_some(Outcome::Taken))
}

/// Queue one message from a trusted connection for the next MCP review.
pub fn defer(files: &Files, person: &PersonId, message: &Message) -> Result<Outcome, Refusal> {
    message_id(message)?;
    let mut opened = files.load(person)?;
    let mut chats = opened.chats()?;
    if let Some(outcome) = read_gate(&opened, &mut chats, &message.chat)? {
        return Ok(outcome);
    }
    if settled(&mut opened, &mut chats, person, message)? {
        return Ok(Outcome::Taken);
    }
    if let Some(id) = &message.matter {
        find_visible(&opened.book, person, id)?;
    }
    if chats.enqueue(message) {
        opened.keep_chats(&chats)?;
    }
    Ok(Outcome::Queued)
}

/// Whether this message was taken before; the mark is written if only the
/// find was there, which an interrupted delivery can leave behind.
fn settled(
    opened: &mut Opened<'_>,
    chats: &mut Chats,
    person: &PersonId,
    message: &Message,
) -> Result<bool, Refusal> {
    if !already_taken(&opened.book, chats, person, &message.chat, &message.link) {
        return Ok(false);
    }
    if chats.take(&message.chat, &message.link) {
        opened.keep_chats(chats)?;
    }
    Ok(true)
}

/// Take one message: the person's decision first, then the model, then one
/// private find per promise. A message from a chat that is refused or not
/// decided yet leaves nothing behind but the one question.
pub async fn intake<F: PromiseFinder>(
    files: &Files,
    person: &PersonId,
    message: &Message,
    finder: &F,
) -> Result<Outcome, Refusal> {
    message_id(message)?;
    let mut opened = files.load(person)?;
    let mut chats = opened.chats()?;
    if let Some(outcome) = read_gate(&opened, &mut chats, &message.chat)? {
        return Ok(outcome);
    }
    if settled(&mut opened, &mut chats, person, message)? {
        return Ok(Outcome::Taken);
    }
    // Never hold the book lock while waiting for an external service.
    drop(opened);
    let promises = finder.find(message).await?;
    let mut opened = files.load(person)?;
    let mut chats = opened.chats()?;
    // The person may have changed their mind while the model was working.
    match chats.reads(&message.chat) {
        Some(true) => {}
        Some(false) => return Ok(Outcome::Refused),
        None => return Ok(Outcome::Undecided { ask: false }),
    }
    if settled(&mut opened, &mut chats, person, message)? {
        return Ok(Outcome::Taken);
    }
    let found = opened.finish_message(
        &mut chats,
        message,
        &promises,
        chrono::Utc::now().timestamp_millis(),
    )?;
    Ok(if found == 0 {
        Outcome::Nothing
    } else {
        Outcome::Found(found)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    const LINK: &str = "https://chat.invalid/c/5/messages/1";

    fn message(chat: &str, link: &str) -> Message {
        Message {
            chat: chat.into(),
            link: link.into(),
            author: "invented-author".into(),
            at: 42,
            text: "invented text".into(),
            matter: None,
        }
    }

    #[test]
    fn only_approved_and_not_taken_messages_are_pending() {
        let mut chats = Chats::default();
        let sample = message("invented-chat", LINK);
        chats.decide(&sample.chat, true, "invented").unwrap();
        assert!(chats.enqueue(&sample));
        assert!(!chats.enqueue(&sample));
        assert_eq!(chats.pending().collect::<Vec<_>>(), vec![&sample]);
        assert!(chats.take(&sample.chat, &sample.link));
        assert!(chats.pending().next().is_none());
        assert!(!chats.enqueue(&sample));
        let next = message(&sample.chat, "https://chat.invalid/next");
        assert!(chats.enqueue(&next));
        chats.decide(&sample.chat, false, "invented").unwrap();
        assert!(chats.pending().next().is_none());
        assert!(!chats.enqueue(&next));
        chats.decide(&sample.chat, true, "invented").unwrap();
        assert!(chats.pending().next().is_none());
    }

    #[test]
    fn a_new_chat_is_asked_once_and_never_read_before_a_yes() {
        let mut chats = Chats::default();
        assert_eq!(chats.gate("invented-chat"), Gate::Undecided { ask: true });
        assert_eq!(chats.gate("invented-chat"), Gate::Undecided { ask: false });
        chats.decide("invented-chat", false, "invented").unwrap();
        assert_eq!(chats.gate("invented-chat"), Gate::Refused);
        chats.decide("invented-chat", true, "invented").unwrap();
        assert_eq!(chats.gate("invented-chat"), Gate::Read);
        // The person may change their mind both ways.
        chats.decide("invented-chat", false, "invented").unwrap();
        assert_eq!(chats.gate("invented-chat"), Gate::Refused);
        assert_eq!(chats.reads("invented-chat"), Some(false));
        assert_eq!(chats.reads("other-chat"), None);
    }

    #[test]
    fn undo_control_restores_a_decision_but_not_discarded_content() {
        let mut chats = Chats::default();
        let sample = message("invented-chat", LINK);
        chats.gate(&sample.chat);
        assert_eq!(chats.chats[0].category, NEW_CATEGORY);
        assert!(!chats.can_undo_control());
        chats.decide(&sample.chat, true, "invented").unwrap();
        assert!(chats.enqueue(&sample));
        chats.decide(&sample.chat, false, "invented").unwrap();
        chats.decide(&sample.chat, false, "invented").unwrap();
        assert!(chats.can_undo_control());
        chats.undo_control();
        chats.undo_control();
        assert_eq!(chats.reads(&sample.chat), Some(true));
        assert!(chats.pending().next().is_none());
    }

    #[test]
    fn deciding_needs_a_category_and_forgetting_asks_again() {
        let mut chats = Chats::default();
        assert!(chats.decide("invented-chat", true, "  ").is_err());
        assert!(chats.chats.is_empty());
        chats.decide("invented-chat", true, " invented ").unwrap();
        assert_eq!(chats.chats[0].category, "invented");
        chats.forget("invented-chat");
        assert_eq!(chats.gate("invented-chat"), Gate::Undecided { ask: true });
    }

    #[test]
    fn a_message_is_taken_once_until_its_chat_is_forgotten() {
        let mut chats = Chats::default();
        chats.decide("invented-chat", true, "invented").unwrap();
        assert!(!chats.taken("invented-chat", LINK));
        assert!(chats.take("invented-chat", LINK));
        assert!(chats.taken("invented-chat", LINK));
        assert!(!chats.take("invented-chat", LINK));
        assert!(!chats.taken("other-chat", LINK));
        chats.forget("invented-chat");
        assert!(!chats.taken("invented-chat", LINK));
    }

    #[test]
    fn each_promise_becomes_one_private_find_with_the_message_link() {
        let person = PersonId("invented-owner".into());
        let id = message_id(&message("invented-chat", LINK)).unwrap();
        let promises = ["first invented promise".to_owned(), "  ".to_owned()];
        let edit = finds(&person, &id, LINK, &promises, 42);
        assert!(edit.matters.is_empty());
        let made: Vec<&Find> = edit
            .finds
            .iter()
            .map(|change| match change {
                FindChange::New(find) => find,
                FindChange::Answered { .. } => panic!("a new find was expected"),
            })
            .collect();
        assert_eq!(made.len(), 1);
        assert_eq!(made[0].text, "first invented promise");
        assert_eq!(made[0].source, LINK);
        assert_eq!(made[0].person, person);
        assert_eq!(made[0].found_at, 42);
        assert_eq!(made[0].answer, None);
        assert_eq!(
            finds(&person, &id, LINK, &["second".to_owned()], 1)
                .finds
                .len(),
            1
        );

        let ids = |link: &str| {
            let id = message_id(&message("invented-chat", link)).unwrap();
            finds(&person, &id, link, &["a".to_owned(), "b".to_owned()], 1)
                .finds
                .iter()
                .map(|change| match change {
                    FindChange::New(find) => find.id.clone(),
                    FindChange::Answered { .. } => panic!("a new find was expected"),
                })
                .collect::<BTreeSet<_>>()
        };
        let two = ids(LINK);
        assert_eq!(two.len(), 2);
        assert_eq!(two, ids(LINK));
        assert!(
            two.iter()
                .all(|id| id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-'))
        );
        assert_ne!(two, ids("https://chat.invalid/c/5/messages/2"));
    }

    #[test]
    fn only_a_message_with_a_chat_a_text_and_a_plain_link_gets_in() {
        let mut blank = message("invented-chat", LINK);
        blank.text = " ".into();
        assert!(message_id(&blank).is_err());
        assert!(message_id(&message(" ", LINK)).is_err());
        assert!(message_id(&message("invented-chat", "../messages/1")).is_err());
        assert!(message_id(&message("invented-chat", "file:///messages/1")).is_err());
        assert!(
            message_id(&message(
                "invented-chat",
                "https://user:pass@chat.invalid/1"
            ))
            .is_err()
        );
        assert!(message_id(&message("invented-chat", "https://chat.invalid/a b")).is_err());
        assert!(message_id(&message("invented-chat", LINK)).is_ok());
    }

    #[test]
    fn a_find_with_the_same_link_counts_as_taken_even_without_the_mark() {
        let person = PersonId("invented-owner".into());
        let other = PersonId("invented-other".into());
        let mut chats = Chats::default();
        chats.decide("invented-chat", true, "invented").unwrap();
        let id = message_id(&message("invented-chat", LINK)).unwrap();
        let mut book = Book::default();
        assert!(!already_taken(
            &book,
            &chats,
            &person,
            "invented-chat",
            LINK,
        ));
        crate::book::apply(
            &mut book,
            &finds(&person, &id, LINK, &["invented promise".to_owned()], 42),
        );
        assert!(already_taken(&book, &chats, &person, "invented-chat", LINK,));
        assert!(!already_taken(&book, &chats, &other, "invented-chat", LINK,));
    }
}
