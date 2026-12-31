//! Local, trusted ingress; no recording upload route is exposed over HTTP.

use exmanager_core::people::PersonId;
use exmanager_mcp::{
    files::Files,
    voice::{self, Destination, Intake, Upload},
};
use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::time::Duration;
use voice_messages::Settings;

const USAGE: &str = "usage: exmanager-mcp voice-intake PERSON-ID --data FOLDER --source LINK [--chat ID | --transcript-only] \
                     [--recording OGG-FILE|-] --transcription-base URL --model MODEL \
                     --key-file FILE --timeout-seconds N --max-bytes N";

struct Args {
    person: PersonId,
    data: PathBuf,
    source: String,
    chat: Option<String>,
    transcript_only: bool,
    recording: Option<PathBuf>,
    settings: Settings,
}

fn parse(mut args: impl Iterator<Item = String>) -> Option<Args> {
    let person = PersonId(args.next()?);
    let mut flags = BTreeMap::new();
    let mut transcript_only = false;
    while let Some(flag) = args.next() {
        if flag == "--transcript-only" {
            if transcript_only {
                return None;
            }
            transcript_only = true;
            continue;
        }
        let value = args.next()?;
        if !matches!(
            flag.as_str(),
            "--data"
                | "--source"
                | "--chat"
                | "--recording"
                | "--transcription-base"
                | "--model"
                | "--key-file"
                | "--timeout-seconds"
                | "--max-bytes"
        ) || value.is_empty()
            || flags.insert(flag, value).is_some()
        {
            return None;
        }
    }
    let seconds = flags.remove("--timeout-seconds")?.parse().ok()?;
    let largest_file = flags.remove("--max-bytes")?.parse().ok()?;
    let chat = flags.remove("--chat");
    if seconds == 0 || largest_file == 0 || (transcript_only && chat.is_some()) {
        return None;
    }
    Some(Args {
        person,
        data: flags.remove("--data")?.into(),
        source: flags.remove("--source")?,
        chat,
        transcript_only,
        recording: flags.remove("--recording").map(PathBuf::from),
        settings: Settings {
            base_address: flags.remove("--transcription-base")?,
            model: flags.remove("--model")?,
            key_file: flags.remove("--key-file")?.into(),
            longest_wait: Duration::from_secs(seconds),
            largest_file,
        },
    })
}

pub async fn run(args: impl Iterator<Item = String>) -> io::Result<()> {
    let args = parse(args).ok_or_else(|| io::Error::other(USAGE))?;
    let files = Files::open(&args.data)?;
    let mut piped = Vec::new();
    let upload = match args.recording.as_deref() {
        Some(path) if path.as_os_str() == "-" => {
            io::stdin()
                .lock()
                .take((args.settings.largest_file as u64).saturating_add(1))
                .read_to_end(&mut piped)?;
            Some(Upload::Bytes(&piped))
        }
        Some(path) => Some(Upload::File(path)),
        None => None,
    };
    let destination = if args.transcript_only {
        Destination::Transcript
    } else {
        Destination::Find {
            chat: args.chat.as_deref(),
        }
    };
    match voice::intake(
        &files,
        &args.person,
        &args.source,
        destination,
        upload,
        &args.settings,
    )
    .await
    .map_err(|error| io::Error::other(error.to_string()))?
    {
        Intake::Done => Ok(()),
        Intake::Transcript(text) => io::stdout().lock().write_all(text.as_bytes()),
        Intake::OriginalKept(error) => {
            eprintln!("Original kept for retry. {error}");
            std::process::exit(2);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn address_and_key_file_are_required_even_for_retries() {
        let base = "test-owner --data data --source https://voice.invalid/a --model invented --timeout-seconds 5 --max-bytes 42";
        let parse = |rest: &str| {
            super::parse(
                base.split_whitespace()
                    .chain(rest.split_whitespace())
                    .map(str::to_owned),
            )
        };
        let address = "--transcription-base https://transcription.invalid/v1";
        let key = "--key-file invented-key-file";
        assert!(parse(address).is_none());
        assert!(parse(key).is_none());
        let both = format!("{address} {key}");
        let args = parse(&both).unwrap();
        assert_eq!(
            args.settings.base_address,
            "https://transcription.invalid/v1"
        );
        assert_eq!(args.settings.key_file, PathBuf::from("invented-key-file"));
        assert_eq!(args.settings.longest_wait, Duration::from_secs(5));
        assert_eq!(args.settings.largest_file, 42);
        assert!(args.recording.is_none());
        assert!(!args.transcript_only);
        assert!(parse(&format!("{both} --chat invented-chat")).is_some());
        assert!(
            parse(&format!("{both} --transcript-only"))
                .unwrap()
                .transcript_only
        );
        assert!(parse(&format!("{both} --chat invented-chat --transcript-only")).is_none());
        assert!(parse(&format!("{both} --transcript-only --transcript-only")).is_none());
        assert!(parse(&format!("{both} {key}")).is_none());
        assert!(parse(&format!("{both} --key invented-value")).is_none());
    }
}
