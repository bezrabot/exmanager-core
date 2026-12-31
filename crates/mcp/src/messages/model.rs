//! Any OpenAI-compatible chat server, from explicit settings. There is no
//! default address and no default model: the operator names a cheap one.

use super::{Message, PromiseFinder};
use crate::book::Refusal;
use reqwest::{Client, redirect, retry};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::time::Duration;
use url::Url;

/// Where the model runs and which model answers.
pub struct ChatModel {
    pub base_address: String,
    pub model: String,
    /// Sent as a bearer token when set; a local server may need none.
    pub key_file: Option<PathBuf>,
    pub longest_wait: Duration,
}

const SYSTEM: &str = "You read one chat message and find the promises in it. A promise is a \
    commitment to do something for somebody, made or accepted in the message. Reply with JSON \
    only, in the form {\"promises\": [\"...\"]}: one short sentence per promise, in the language \
    of the message, naming who promised what. Reply {\"promises\": []} when there is none.";

fn refuse(what: &str) -> Refusal {
    Refusal::Invalid(what.into())
}

fn endpoint(base_address: &str) -> Result<Url, Refusal> {
    let invalid = || refuse("Invalid model base address.");
    if !(base_address.starts_with("http://") || base_address.starts_with("https://"))
        || base_address.contains(|c: char| c.is_whitespace() || c.is_control() || c == '\\')
    {
        return Err(invalid());
    }
    let mut url = Url::parse(base_address.trim_end_matches('/')).map_err(|_| invalid())?;
    if url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(invalid());
    }
    url.path_segments_mut()
        .map_err(|()| invalid())?
        .pop_if_empty()
        .extend(["chat", "completions"]);
    Ok(url)
}

/// The answer itself, without the markdown code fence a cheap model likes to
/// add. Inside the fence the first word is the language tag; it is dropped
/// only when the answer does not start with `{`.
pub(crate) fn unfenced(content: &str) -> &str {
    let text = content.trim();
    let Some(inner) = text
        .strip_prefix("```")
        .and_then(|rest| rest.strip_suffix("```"))
    else {
        return text;
    };
    let inner = inner.trim();
    if inner.starts_with('{') {
        return inner;
    }
    inner
        .split_once(char::is_whitespace)
        .map_or(inner, |(_, rest)| rest.trim())
}

fn first_answer(body: &[u8]) -> Result<String, Refusal> {
    let invalid = || refuse("The model server returned an invalid answer.");
    let answer: Value = serde_json::from_slice(body).map_err(|_| invalid())?;
    answer["choices"][0]["message"]["content"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(invalid)
}

/// The promises from the answer. A broken reply never becomes a find.
fn promises(content: &str) -> Result<Vec<String>, Refusal> {
    let invalid = || refuse("The model server returned an invalid answer.");
    let parsed: Value = serde_json::from_str(unfenced(content)).map_err(|_| invalid())?;
    let list = parsed["promises"].as_array().ok_or_else(invalid)?;
    Ok(list
        .iter()
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
        .collect())
}

fn transport(error: reqwest::Error) -> Refusal {
    refuse(if error.is_timeout() {
        "The model request timed out."
    } else {
        "Communication with the model server failed."
    })
}

impl ChatModel {
    pub(crate) async fn complete(&self, system: &str, user: &str) -> Result<String, Refusal> {
        if self.model.trim().is_empty() {
            return Err(refuse("No model was configured."));
        }
        let url = endpoint(&self.base_address)?;
        let body = json!({
            "model": self.model,
            "temperature": 0,
            "messages": [
                {"role": "system", "content": system},
                {"role": "user", "content": user},
            ]
        });
        let mut request = Client::builder()
            .redirect(redirect::Policy::none())
            .no_proxy()
            .retry(retry::never())
            .build()
            .map_err(|_| refuse("Communication with the model server failed."))?
            .post(url)
            .timeout(self.longest_wait)
            .json(&body);
        if let Some(path) = &self.key_file {
            let key = std::fs::read_to_string(path)
                .map_err(|_| refuse("The model key is missing or invalid."))?;
            request = request.bearer_auth(key.trim());
        }
        let response = request.send().await.map_err(transport)?;
        if !response.status().is_success() {
            return Err(refuse(&format!(
                "The model server returned HTTP {}.",
                response.status().as_u16()
            )));
        }
        first_answer(&response.bytes().await.map_err(transport)?)
    }
}

impl PromiseFinder for ChatModel {
    async fn find(&self, message: &Message) -> Result<Vec<String>, Refusal> {
        let time = chrono::DateTime::from_timestamp_millis(message.at)
            .map_or_else(|| message.at.to_string(), |time| time.to_rfc3339());
        let user = format!(
            "From: {}\nTime: {time}\nText: {}",
            message.author, message.text
        );
        promises(&self.complete(SYSTEM, &user).await?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message() -> Message {
        Message {
            chat: "invented-chat".into(),
            link: "https://chat.invalid/c/5/messages/1".into(),
            author: "invented-author".into(),
            at: 1_767_072_000_000,
            text: "invented text".into(),
            matter: None,
        }
    }

    #[test]
    fn the_address_is_the_configured_base_plus_chat_completions() {
        assert_eq!(
            endpoint("https://model.invalid/api%2Fpart/")
                .unwrap()
                .as_str(),
            "https://model.invalid/api%2Fpart/chat/completions"
        );
        for invalid in [
            "bad",
            "http://",
            "https://model.invalid/path?query",
            "https://model.invalid/#fragment",
            "https://user:password@model.invalid",
            "https://model.invalid/with space",
        ] {
            assert!(endpoint(invalid).is_err(), "{invalid}");
        }
    }

    #[tokio::test]
    async fn a_model_is_required_before_any_request() {
        let finder = ChatModel {
            base_address: "https://model.invalid/v1".into(),
            model: " ".into(),
            key_file: None,
            longest_wait: Duration::from_secs(1),
        };
        assert!(finder.find(&message()).await.is_err());
    }

    #[test]
    fn promises_come_from_the_first_choice_as_trimmed_strings() {
        let answer = |content: &str| {
            let body = serde_json::to_vec(&json!({"choices": [{"message": {"content": content}}]}))
                .unwrap();
            promises(&first_answer(&body)?)
        };
        assert_eq!(
            answer(r#"{"promises": [" first invented promise ", "", 7, "second"]}"#),
            Ok(vec![
                "first invented promise".to_owned(),
                "second".to_owned()
            ])
        );
        assert_eq!(answer(r#"{"promises": []}"#), Ok(vec![]));
        // A cheap model often wraps the answer in a fence; that is still an answer.
        for fenced in [
            "```json\n{\"promises\": [\"fenced invented promise\"]}\n```",
            "```\n{\"promises\": [\"fenced invented promise\"]}\n```",
            "```json {\"promises\": [\"fenced invented promise\"]} ```",
        ] {
            assert_eq!(
                answer(fenced),
                Ok(vec!["fenced invented promise".to_owned()]),
                "{fenced}"
            );
        }
        assert_eq!(answer("```json\n{\"promises\": []}\n```"), Ok(vec![]));
        for body in [
            br#"{"choices":[]}"#.as_slice(),
            br#"{"choices":[{"message":{}}]}"#,
        ] {
            assert!(first_answer(body).is_err());
        }
        for invalid in [
            "```json\nnot json\n```",
            "```",
            "```json\n{\"promises\": []}\n``` and more",
            "",
            "{",
            "{}",
            r#"{"choices": []}"#,
            r#"{"choices": [{"message": {}}]}"#,
            r#"{"choices": [{"message": {"content": "not json"}}]}"#,
            r#"{"choices": [{"message": {"content": "{\"other\": []}"}}]}"#,
        ] {
            assert!(answer(invalid).is_err(), "{invalid}");
        }
    }
}
