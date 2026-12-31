//! Local, trusted commands for the chat list and for messages; no message
//! route is exposed over HTTP.

use exmanager_core::people::PersonId;
use exmanager_mcp::{
    files::Files,
    messages::{self, ChatModel, Message, Outcome},
};
use std::collections::BTreeMap;
use std::io::{self, Read};
use std::path::PathBuf;
use std::time::Duration;

const USAGE: &str = "usage: exmanager-mcp chats PERSON-ID --data FOLDER \
                     [CHAT-ID --read yes|no --category NAME | CHAT-ID --forget | CHAT-ID --check LINK] | \
                     exmanager-mcp message-intake PERSON-ID --data FOLDER --chat ID --link LINK \
                     --at MILLIS [--author WHO --text TEXT | --message-stdin] [--defer [--matter MATTER-ID] | --model-base URL --model NAME \
                     [--key-file FILE] --timeout-seconds N]";

fn refused(error: impl std::fmt::Display) -> io::Error {
    io::Error::other(error.to_string())
}

struct ChatsArgs {
    person: PersonId,
    data: PathBuf,
    chat: Option<String>,
    read: Option<bool>,
    category: Option<String>,
    forget: bool,
    check: Option<String>,
}

fn parse_chats(args: impl Iterator<Item = String>) -> Option<ChatsArgs> {
    let mut args = args.peekable();
    let person = PersonId(args.next()?);
    let chat = args.next_if(|arg| !arg.starts_with("--"));
    let mut flags = BTreeMap::new();
    let mut forget = false;
    while let Some(flag) = args.next() {
        if flag == "--forget" {
            forget = true;
            continue;
        }
        let value = args.next()?;
        if !matches!(
            flag.as_str(),
            "--data" | "--read" | "--category" | "--check"
        ) || value.is_empty()
            || flags.insert(flag, value).is_some()
        {
            return None;
        }
    }
    let data = flags.remove("--data")?;
    let read = match flags.remove("--read").as_deref() {
        None => None,
        Some("yes") => Some(true),
        Some("no") => Some(false),
        Some(_) => return None,
    };
    Some(ChatsArgs {
        person,
        data: data.into(),
        chat,
        read,
        category: flags.remove("--category"),
        forget,
        check: flags.remove("--check"),
    })
}

/// The person's own chat list: show it, decide a chat, or forget it.
pub fn chats(args: impl Iterator<Item = String>) -> io::Result<()> {
    let args = parse_chats(args).ok_or_else(|| io::Error::other(USAGE))?;
    let files = Files::open(&args.data)?;
    let person = &args.person;
    match (args.chat, args.read, args.category, args.forget, args.check) {
        (None, None, None, false, None) => {
            for chat in messages::list(&files, person).map_err(refused)?.chats {
                let read = match chat.read {
                    Some(true) => "yes",
                    Some(false) => "no",
                    None => "undecided",
                };
                println!(
                    "{}\tread={read}\tcategory={}\ttaken={}",
                    chat.id,
                    chat.category,
                    chat.taken.len()
                );
            }
        }
        (Some(chat), None, None, true, None) => {
            messages::forget(&files, person, &chat).map_err(refused)?
        }
        (Some(chat), Some(read), Some(category), false, None) => {
            messages::decide(&files, person, &chat, read, &category).map_err(refused)?
        }
        (Some(chat), None, None, false, Some(link)) => {
            match messages::check(&files, person, &chat, &link).map_err(refused)? {
                None => println!("read"),
                Some(outcome) => println!("{}", outcome_line(outcome, &chat)),
            }
        }
        _ => return Err(io::Error::other(USAGE)),
    }
    Ok(())
}

struct Intake {
    person: PersonId,
    data: PathBuf,
    message: Message,
    finder: Option<ChatModel>,
    from_stdin: bool,
}

fn parse_intake(mut args: impl Iterator<Item = String>) -> Option<Intake> {
    let person = PersonId(args.next()?);
    let mut flags = BTreeMap::new();
    let mut defer = false;
    let mut from_stdin = false;
    while let Some(flag) = args.next() {
        if flag == "--message-stdin" && !from_stdin {
            from_stdin = true;
            continue;
        }
        if flag == "--defer" && !defer {
            defer = true;
            continue;
        }
        let value = args.next()?;
        if !matches!(
            flag.as_str(),
            "--data"
                | "--chat"
                | "--link"
                | "--author"
                | "--at"
                | "--text"
                | "--matter"
                | "--model-base"
                | "--model"
                | "--key-file"
                | "--timeout-seconds"
        ) || value.is_empty()
            || flags.insert(flag, value).is_some()
        {
            return None;
        }
    }
    let message = Message {
        chat: flags.remove("--chat")?,
        link: flags.remove("--link")?,
        author: if from_stdin {
            String::new()
        } else {
            flags.remove("--author")?
        },
        at: flags.remove("--at")?.parse().ok()?,
        text: if from_stdin {
            String::new()
        } else {
            flags.remove("--text")?
        },
        matter: if defer {
            flags.remove("--matter")
        } else {
            None
        },
    };
    let finder = if defer {
        if flags.len() != 1 {
            return None;
        }
        None
    } else {
        let seconds = flags.remove("--timeout-seconds")?.parse().ok()?;
        if seconds == 0 {
            return None;
        }
        Some(ChatModel {
            base_address: flags.remove("--model-base")?,
            model: flags.remove("--model")?,
            key_file: flags.remove("--key-file").map(PathBuf::from),
            longest_wait: Duration::from_secs(seconds),
        })
    };
    let data = flags.remove("--data")?.into();
    if !flags.is_empty() {
        return None;
    }
    Some(Intake {
        message,
        finder,
        data,
        person,
        from_stdin,
    })
}

// Keep the sender and text out of the subprocess arguments.
fn message_input(input: &str) -> Option<(&str, &str)> {
    let (author, text) = input.split_once('\0')?;
    (input.len() <= 262_144 && !author.trim().is_empty() && !text.trim().is_empty())
        .then_some((author, text))
}

fn outcome_line(outcome: Outcome, chat: &str) -> String {
    match outcome {
        Outcome::Queued => "queued for chat review".to_owned(),
        Outcome::Found(count) => format!("found {count}"),
        Outcome::Nothing => "nothing".to_owned(),
        Outcome::Taken => "already taken".to_owned(),
        Outcome::Refused => "refused".to_owned(),
        Outcome::Undecided { ask: true } => format!("ask: may I read chat {chat}?"),
        Outcome::Undecided { ask: false } => "undecided".to_owned(),
    }
}

/// Take one message. The command prints what happened to it and succeeds in
/// every decided case; a refused or undecided chat is not a failure.
pub async fn intake(args: impl Iterator<Item = String>) -> io::Result<()> {
    let Intake {
        person,
        data,
        mut message,
        finder,
        from_stdin,
    } = parse_intake(args).ok_or_else(|| io::Error::other(USAGE))?;
    if from_stdin {
        let mut input = String::new();
        io::stdin().take(262_145).read_to_string(&mut input)?;
        let (author, text) = message_input(&input).ok_or_else(|| io::Error::other(USAGE))?;
        message.author = author.to_owned();
        message.text = text.to_owned();
    }
    let files = Files::open(&data)?;
    let outcome = match finder {
        Some(finder) => messages::intake(&files, &person, &message, &finder).await,
        None => messages::defer(&files, &person, &message),
    };
    println!("{}", outcome_line(outcome.map_err(refused)?, &message.chat));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_input_splits_sender_from_message_and_rejects_missing_fields() {
        assert_eq!(
            message_input("invented\0two\nlines"),
            Some(("invented", "two\nlines"))
        );
        assert!(message_input("invented").is_none());
        assert!(message_input("invented\0 ").is_none());
    }

    fn words(text: &str) -> impl Iterator<Item = String> {
        text.split_whitespace().map(str::to_owned)
    }

    const MESSAGE: &str = "invented-owner --data data --chat invented-chat \
        --link https://chat.invalid/c/5/messages/1 --author invented-author --at 1767072000000 \
        --text words --model-base https://model.invalid/v1 --model invented-model \
        --timeout-seconds 5";

    #[test]
    fn every_message_setting_is_required_once_and_the_key_file_is_optional() {
        let args = parse_intake(words(MESSAGE)).unwrap();
        assert_eq!(args.person, PersonId("invented-owner".into()));
        assert_eq!(args.message.at, 1_767_072_000_000);
        let finder = args.finder.unwrap();
        assert_eq!(finder.model, "invented-model");
        assert_eq!(finder.longest_wait, Duration::from_secs(5));
        assert!(finder.key_file.is_none());
        let queued = MESSAGE.split(" --model-base").next().unwrap();
        assert!(
            parse_intake(words(&format!("{queued} --defer")))
                .unwrap()
                .finder
                .is_none()
        );
        assert!(parse_intake(words(&format!("{MESSAGE} --defer"))).is_none());
        assert_eq!(
            parse_intake(words(&format!("{MESSAGE} --key-file key")))
                .unwrap()
                .finder
                .unwrap()
                .key_file,
            Some(PathBuf::from("key"))
        );
        assert!(parse_intake(words(&MESSAGE.replace("--model invented-model ", ""))).is_none());
        assert!(
            parse_intake(words(&format!("{MESSAGE} --key-file key --key-file other"))).is_none()
        );
        assert!(parse_intake(words(&format!("{MESSAGE} --key invented-value"))).is_none());
        assert!(
            parse_intake(words(
                &MESSAGE.replace("--timeout-seconds 5", "--timeout-seconds 0")
            ))
            .is_none()
        );
        assert!(
            parse_intake(words(
                &MESSAGE.replace("--at 1767072000000", "--at tomorrow")
            ))
            .is_none()
        );
    }

    #[test]
    fn a_chat_is_decided_with_a_yes_or_a_no_and_a_category() {
        let list = parse_chats(words("invented-owner --data data")).unwrap();
        assert_eq!((list.chat, list.read, list.forget), (None, None, false));
        let decide = parse_chats(words(
            "invented-owner invented-chat --data data --read no --category work",
        ))
        .unwrap();
        assert_eq!(decide.chat.as_deref(), Some("invented-chat"));
        assert_eq!(
            (decide.read, decide.category.as_deref()),
            (Some(false), Some("work"))
        );
        let forget =
            parse_chats(words("invented-owner invented-chat --data data --forget")).unwrap();
        assert!(forget.forget);
        assert!(parse_chats(words("invented-owner --data data --read maybe")).is_none());
        assert!(parse_chats(words("invented-owner --data data --read yes --read no")).is_none());
        assert!(parse_chats(words("invented-owner --data data --unknown value")).is_none());
        assert!(parse_chats(words("invented-owner")).is_none());
    }
}
