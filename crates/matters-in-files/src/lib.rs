//! Markdown records with YAML front matter. Give each [`Store`] a folder
//! already authorized for its caller; this crate does not grant access.

pub mod batch;
mod occasions;
mod store;

pub use occasions::{OccasionStore, RecordedOccasion, Reported};
pub use store::{Committed, Load, LoadIssue, SetAside, Snapshot, Store, StoreError, file_name};

use exmanager_core::matters::Matter;
use exmanager_core::people::{Group, Person};
use serde::{Serialize, de::DeserializeOwned};
use serde_yaml_ng::Mapping;
use std::fmt;

/// A YAML mapping with a stable id, independent of its parent and other links.
pub trait Record: Serialize + DeserializeOwned {
    fn id(&self) -> &str;
}

impl Record for Matter {
    fn id(&self) -> &str {
        &self.id.0
    }
}

impl Record for Person {
    fn id(&self) -> &str {
        &self.id.0
    }
}

impl Record for Group {
    fn id(&self) -> &str {
        &self.id.0
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Document<T> {
    pub record: T,
    /// Unrecognized YAML fields, including nested values.
    pub extra: Mapping,
    /// Everything after the closing delimiter's newline, without normalization.
    pub body: String,
}

impl<T> Document<T> {
    pub fn new(record: T) -> Self {
        Self {
            record,
            extra: Mapping::new(),
            body: String::new(),
        }
    }
}

/// Format the fields and append the Markdown body verbatim. Known fields
/// override any same-named extras. YAML formatting may be normalized.
pub fn record_to_text<T: Record>(document: &Document<T>) -> Result<String, serde_yaml_ng::Error> {
    format_document(&document.record, &document.extra, &document.body)
}

fn format_document<T: Record>(
    record: &T,
    extra: &Mapping,
    body: &str,
) -> Result<String, serde_yaml_ng::Error> {
    let mut fields = fields_of(record)?;
    for (key, value) in extra {
        fields.entry(key.clone()).or_insert_with(|| value.clone());
    }
    let header = serde_yaml_ng::to_string(&fields)?;
    Ok(format!("---\n{header}---\n{body}"))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseError {
    pub line: usize,
    pub message: String,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

impl std::error::Error for ParseError {}

/// Decode a Markdown document. Error lines are relative to the whole file,
/// including the opening delimiter.
pub fn text_to_record<T: Record>(text: &str) -> Result<Document<T>, ParseError> {
    let (header, body) = split_front_matter(text)?;
    let yaml_error = |error: serde_yaml_ng::Error| yaml_error_at(header, error);
    let record = serde_yaml_ng::from_str(header).map_err(yaml_error)?;
    let mut extra: Mapping = serde_yaml_ng::from_str(header).map_err(yaml_error)?;
    for key in fields_of(&record).map_err(yaml_error)?.keys() {
        extra.remove(key);
    }
    Ok(Document {
        record,
        extra,
        body: body.into(),
    })
}

fn yaml_error_at(header: &str, error: serde_yaml_ng::Error) -> ParseError {
    let message = error.to_string();
    // Serde reports duplicate keys at the enclosing mapping. The YAML loader
    // can locate the duplicate entry itself; use it only for this diagnostic.
    if message.starts_with("duplicate ")
        && let Err(duplicate) = yaml_rust2::YamlLoader::load_from_str(header)
    {
        return ParseError {
            line: duplicate.marker().line(),
            message: duplicate.info().into(),
        };
    }
    ParseError {
        line: error.location().map_or(2, |location| location.line()),
        message,
    }
}

fn fields_of<T: Record>(record: &T) -> Result<Mapping, serde_yaml_ng::Error> {
    match serde_yaml_ng::to_value(record)? {
        serde_yaml_ng::Value::Mapping(fields) => Ok(fields),
        value => serde_yaml_ng::from_value(value),
    }
}

fn split_front_matter(text: &str) -> Result<(&str, &str), ParseError> {
    let delimiter = |line: &str| line.trim_end_matches(['\r', '\n']) == "---";
    let mut lines = text.split_inclusive('\n');
    let opening = lines
        .next()
        .filter(|line| delimiter(line))
        .ok_or_else(|| ParseError {
            line: 1,
            message: "expected opening front matter delimiter (---)".into(),
        })?;
    let mut end = opening.len();
    let mut eof_line = 2;
    for line in lines {
        if delimiter(line) {
            return Ok((&text[..end], &text[end + line.len()..]));
        }
        end += line.len();
        eof_line += 1;
    }
    Err(ParseError {
        line: eof_line,
        message: "missing closing front matter delimiter (---)".into(),
    })
}

#[cfg(test)]
mod tests;
