//! Who is calling. For now a person is known by a token from a file outside
//! the repository; sign-in with OAuth will be one more [`Callers`] and nothing
//! else in the server has to change.

use exmanager_core::people::PersonId;
use http::HeaderMap;
use std::collections::BTreeMap;

pub trait Callers: Send + Sync + 'static {
    /// The person behind a request, or `None`: such a request gets nothing.
    fn who(&self, headers: &HeaderMap) -> Option<PersonId>;
}

/// Tokens from a file, one `TOKEN PERSON-ID` per line; `#` starts a comment.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tokens(BTreeMap<String, PersonId>);

/// A broken line is skipped with a warning, the rest still works.
pub fn parse_tokens(text: &str) -> (Tokens, Vec<String>) {
    let mut tokens = BTreeMap::new();
    let mut warnings = Vec::new();
    for (number, line) in text.lines().enumerate() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        match line.split_whitespace().collect::<Vec<_>>()[..] {
            [token, person] if token.len() >= 16 => {
                tokens.insert(token.to_owned(), PersonId(person.to_owned()));
            }
            _ => warnings.push(format!(
                "token file line {}: expected `TOKEN PERSON-ID` with a token of 16+ characters",
                number + 1
            )),
        }
    }
    (Tokens(tokens), warnings)
}

impl Callers for Tokens {
    fn who(&self, headers: &HeaderMap) -> Option<PersonId> {
        let value = headers.get(http::header::AUTHORIZATION)?.to_str().ok()?;
        let token = value.strip_prefix("Bearer ")?.trim();
        self.0.get(token).cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(value: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(http::header::AUTHORIZATION, value.parse().unwrap());
        headers
    }

    #[test]
    fn a_known_bearer_token_names_its_person_and_nothing_else_does() {
        let text = "# invented\nanna-token-0123456789 anna\n\nshort boris\nboris-token-0123456789 boris # x\n";
        let (tokens, warnings) = parse_tokens(text);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("line 4"));
        let who = |value: &str| tokens.who(&headers(value)).map(|p| p.0);
        assert_eq!(who("Bearer anna-token-0123456789").as_deref(), Some("anna"));
        assert_eq!(
            who("Bearer boris-token-0123456789").as_deref(),
            Some("boris")
        );
        assert_eq!(who("Bearer short"), None);
        assert_eq!(who("Bearer unknown-token-0123456789"), None);
        assert_eq!(who("anna-token-0123456789"), None);
        assert_eq!(tokens.who(&HeaderMap::new()), None);
    }
}
