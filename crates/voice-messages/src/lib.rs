//! Multipart transcription for private recordings.
//!
//! The caller owns the recording throughout. On failure it can report the
//! error and keep the same recording for a retry instead of creating a matter.

use std::{fmt, path::PathBuf, time::Duration};

use reqwest::{Client, Request, Url, multipart, redirect, retry};

/// Required settings; there is no default destination or credential.
pub struct Settings {
    pub base_address: String,
    pub model: String,
    pub key_file: PathBuf,
    pub longest_wait: Duration,
    pub largest_file: usize,
}

/// Safe to display: no upstream body, address, credential or recording data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TranscriptionError {
    InvalidAddress,
    InvalidModel,
    FileTooLarge,
    EmptyAudio,
    KeyUnavailable,
    Timeout,
    ConnectionFailed,
    Http(u16),
    InvalidResponse,
    EmptyText,
}

impl fmt::Display for TranscriptionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidAddress => "Invalid transcription base address.",
            Self::InvalidModel => "No transcription model was configured.",
            Self::FileTooLarge => "The recording exceeds the configured size limit.",
            Self::EmptyAudio => "The recording is empty.",
            Self::KeyUnavailable => "The transcription key is missing or invalid.",
            Self::Timeout => "Transcription timed out.",
            Self::ConnectionFailed => "Communication with the transcription server failed.",
            Self::Http(code) => return write!(f, "The transcription server returned HTTP {code}."),
            Self::InvalidResponse => "The transcription server returned an invalid answer.",
            Self::EmptyText => "No text was recognized.",
        })
    }
}

impl std::error::Error for TranscriptionError {}

struct Recording<'a> {
    bytes: &'a [u8],
    file_name: &'a str,
    language_hint: Option<&'a str>,
}

fn endpoint(settings: &Settings, bytes: &[u8]) -> Result<Url, TranscriptionError> {
    use TranscriptionError::*;

    if bytes.is_empty() {
        return Err(EmptyAudio);
    }
    if bytes.len() > settings.largest_file {
        return Err(FileTooLarge);
    }
    if settings.model.trim().is_empty() {
        return Err(InvalidModel);
    }
    let base = &settings.base_address;
    if !(base.starts_with("http://") || base.starts_with("https://"))
        || base.contains(|c: char| c.is_whitespace() || c.is_control() || c == '\\')
    {
        return Err(InvalidAddress);
    }
    let mut url = Url::parse(base.trim_end_matches('/')).map_err(|_| InvalidAddress)?;
    if url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(InvalidAddress);
    }
    url.path_segments_mut()
        .map_err(|()| InvalidAddress)?
        .pop_if_empty()
        .extend(["audio", "transcriptions"]);
    Ok(url)
}

/// A fresh form (with its already chosen boundary) and client come from the shell.
fn build_request(
    client: &Client,
    url: Url,
    mut form: multipart::Form,
    settings: &Settings,
    key: &str,
    recording: Recording<'_>,
) -> Result<Request, TranscriptionError> {
    let key = key.trim();
    if key.is_empty() || key.bytes().any(|byte| !byte.is_ascii_graphic()) {
        return Err(TranscriptionError::KeyUnavailable);
    }

    form = form
        .text("model", settings.model.clone())
        .text("response_format", "json");
    if let Some(language) = recording
        .language_hint
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        form = form.text("language", language.to_owned());
    }
    let file = multipart::Part::bytes(recording.bytes.to_vec())
        .file_name(recording.file_name.to_owned())
        .mime_str("audio/ogg")
        .expect("constant MIME type is valid");
    client
        .post(url)
        .bearer_auth(key)
        .timeout(settings.longest_wait)
        .multipart(form.part("file", file))
        .build()
        .map_err(|_| TranscriptionError::KeyUnavailable)
}

fn read_answer(body: &[u8]) -> Result<String, TranscriptionError> {
    use TranscriptionError::*;

    if body.iter().all(u8::is_ascii_whitespace) {
        return Err(EmptyText);
    }
    let value: serde_json::Value = serde_json::from_slice(body).map_err(|_| InvalidResponse)?;
    let text = value
        .get("text")
        .and_then(serde_json::Value::as_str)
        .ok_or(InvalidResponse)?
        .trim();
    if text.is_empty() {
        Err(EmptyText)
    } else {
        Ok(text.to_owned())
    }
}

fn transport_error(error: reqwest::Error) -> TranscriptionError {
    if error.is_timeout() {
        TranscriptionError::Timeout
    } else {
        TranscriptionError::ConnectionFailed
    }
}

/// Send OGG/Opus bytes unchanged, only to the configured address.
/// The HTTP deadline covers both sending the request and reading the response.
pub async fn transcribe(
    settings: &Settings,
    audio: &[u8],
    file_name: &str,
    language_hint: Option<&str>,
) -> Result<String, TranscriptionError> {
    let url = endpoint(settings, audio)?;
    let key = tokio::fs::read_to_string(&settings.key_file)
        .await
        .map_err(|_| TranscriptionError::KeyUnavailable)?;
    let client = Client::builder()
        .redirect(redirect::Policy::none())
        .no_proxy()
        .retry(retry::never())
        .build()
        .map_err(transport_error)?;
    let request = build_request(
        &client,
        url,
        multipart::Form::new(),
        settings,
        &key,
        Recording {
            bytes: audio,
            file_name,
            language_hint,
        },
    )?;
    let response = client.execute(request).await.map_err(transport_error)?;
    if !response.status().is_success() {
        return Err(TranscriptionError::Http(response.status().as_u16()));
    }
    read_answer(&response.bytes().await.map_err(transport_error)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use TranscriptionError::*;
    use reqwest::{
        Method,
        header::{AUTHORIZATION, CONTENT_TYPE},
    };

    fn settings(base_address: &str) -> Settings {
        Settings {
            base_address: base_address.into(),
            model: "invented-model".into(),
            key_file: "unused".into(),
            longest_wait: Duration::from_secs(1),
            largest_file: 1,
        }
    }

    #[test]
    fn validates_destination_and_audio_before_upload() {
        let mut settings = settings("https://sample.invalid/api%2Fpart/");
        assert_eq!(
            endpoint(&settings, b"x").unwrap().as_str(),
            "https://sample.invalid/api%2Fpart/audio/transcriptions"
        );
        assert_eq!(endpoint(&settings, b""), Err(EmptyAudio));
        assert_eq!(endpoint(&settings, b"xx"), Err(FileTooLarge));
        for invalid in [
            "bad",
            "http://",
            "https://sample.invalid/path?query",
            "https://sample.invalid/#fragment",
            "https://user:password@sample.invalid",
            "https://sample.invalid/with space",
        ] {
            settings.base_address = invalid.into();
            assert_eq!(endpoint(&settings, b"x"), Err(InvalidAddress));
        }
        settings.model.clear();
        assert_eq!(endpoint(&settings, b"x"), Err(InvalidModel));
    }

    #[test]
    fn builds_a_post_with_sensitive_auth_and_request_deadline() {
        let settings = settings("http://sample.invalid");
        let client = Client::builder().no_proxy().build().unwrap();
        let request = |key| {
            build_request(
                &client,
                endpoint(&settings, b"x").unwrap(),
                multipart::Form::new(),
                &settings,
                key,
                Recording {
                    bytes: b"x",
                    file_name: "sample.ogg",
                    language_hint: None,
                },
            )
        };
        let request_ok = request("invented-token\n").unwrap();
        assert_eq!(request_ok.method(), Method::POST);
        assert_eq!(request_ok.timeout(), Some(&settings.longest_wait));
        assert_eq!(request_ok.headers()[AUTHORIZATION], "Bearer invented-token");
        assert!(request_ok.headers()[AUTHORIZATION].is_sensitive());
        assert!(
            request_ok.headers()[CONTENT_TYPE]
                .to_str()
                .unwrap()
                .starts_with("multipart/form-data; boundary=")
        );
        assert!(matches!(request("   "), Err(KeyUnavailable)));
        assert!(matches!(request("two\nlines"), Err(KeyUnavailable)));
    }

    #[test]
    fn recognizes_only_nonblank_text() {
        assert_eq!(read_answer(br#"{"text":" words "}"#), Ok("words".into()));
        for empty in [b"".as_slice(), b" \r\n", br#"{"text":"  "}"#] {
            assert_eq!(read_answer(empty), Err(EmptyText));
        }
        for invalid in [b"{".as_slice(), b"{}", br#"{"text":42}"#] {
            assert_eq!(read_answer(invalid), Err(InvalidResponse));
        }
    }

    #[test]
    fn failures_are_clear_without_the_upstream_body() {
        assert_eq!(Timeout.to_string(), "Transcription timed out.");
        assert_eq!(EmptyText.to_string(), "No text was recognized.");
        assert_eq!(
            Http(503).to_string(),
            "The transcription server returned HTTP 503."
        );
    }
}
