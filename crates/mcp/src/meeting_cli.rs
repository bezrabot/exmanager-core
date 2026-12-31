//! Trusted local handoff for a recorder export or a person's transcript file.

use exmanager_core::people::PersonId;
use exmanager_mcp::{files::Files, meeting, messages::ChatModel};
use std::collections::BTreeMap;
use std::io;
use std::path::PathBuf;
use std::time::Duration;

const USAGE: &str = "usage: exmanager-mcp meeting-intake PERSON-ID --data FOLDER \
    --transcript UTF8-FILE [--source RECORDER-LINK] --consent yes \
    --model-base URL --model NAME [--key-file FILE] --timeout-seconds N";
const CONSENT: &str =
    "Confirm participant consent to recording and model processing first with --consent yes.";

struct Args {
    person: PersonId,
    data: PathBuf,
    file: PathBuf,
    source: Option<String>,
    model: ChatModel,
}

fn parse(mut args: impl Iterator<Item = String>) -> Result<Args, &'static str> {
    let person = PersonId(args.next().filter(|id| !id.is_empty()).ok_or(USAGE)?);
    let mut flags = BTreeMap::new();
    while let Some(flag) = args.next() {
        let value = args.next().ok_or(USAGE)?;
        if !matches!(
            flag.as_str(),
            "--data"
                | "--transcript"
                | "--source"
                | "--consent"
                | "--model-base"
                | "--model"
                | "--key-file"
                | "--timeout-seconds"
        ) || value.is_empty()
            || flags.insert(flag, value).is_some()
        {
            return Err(USAGE);
        }
    }
    if flags.remove("--consent").as_deref() != Some("yes") {
        return Err(CONSENT);
    }
    let seconds = flags
        .remove("--timeout-seconds")
        .and_then(|seconds| seconds.parse().ok())
        .filter(|&n| n > 0)
        .ok_or(USAGE)?;
    Ok(Args {
        person,
        data: flags.remove("--data").ok_or(USAGE)?.into(),
        file: flags.remove("--transcript").ok_or(USAGE)?.into(),
        source: flags.remove("--source"),
        model: ChatModel {
            base_address: flags.remove("--model-base").ok_or(USAGE)?,
            model: flags.remove("--model").ok_or(USAGE)?,
            key_file: flags.remove("--key-file").map(PathBuf::from),
            longest_wait: Duration::from_secs(seconds),
        },
    })
}

pub async fn run(args: impl Iterator<Item = String>) -> io::Result<()> {
    // No transcript read, vault opened, or model called until consent passes.
    let args = parse(args).map_err(io::Error::other)?;
    let files = Files::open(&args.data)?;
    match meeting::intake(
        &files,
        &args.person,
        &args.file,
        args.source.as_deref(),
        &args.model,
    )
    .await
    .map_err(|error| io::Error::other(error.to_string()))?
    {
        meeting::Outcome::Found(n) => println!("found {n}"),
        meeting::Outcome::Nothing => println!("nothing"),
        meeting::Outcome::Taken => println!("already taken"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_file_handoff_requires_explicit_consent_and_model_settings() {
        let check = |extras: &str| {
            let args = format!(
                "fixture --data data --transcript input.txt --model-base \
                https://model.invalid --model fixture-model --timeout-seconds 5 {extras}"
            );
            parse(args.split_whitespace().map(str::to_owned))
        };
        assert_eq!(check("").err(), Some(CONSENT));
        assert_eq!(check("--consent no").err(), Some(CONSENT));
        assert!(check("--consent yes --consent yes").is_err());
        let local = check("--consent yes").ok().unwrap();
        assert_eq!(local.file, PathBuf::from("input.txt"));
        assert!(local.source.is_none());
        let recorder = check("--consent yes --source https://recorder.invalid/5")
            .ok()
            .unwrap();
        assert_eq!(
            recorder.source.as_deref(),
            Some("https://recorder.invalid/5")
        );
    }
}
