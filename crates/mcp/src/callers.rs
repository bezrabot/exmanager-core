//! Maps each MCP HTTP request to an ExManager person.
use exmanager_core::people::PersonId;
use http::{HeaderMap, header};

pub use crate::oauth::OAuth;

pub trait Callers: Send + Sync + 'static {
    /// The person behind a request, or `None`: such a request gets nothing.
    fn who(&self, headers: &HeaderMap) -> Option<PersonId>;

    /// A one-time sign-in link for the signed-in person themselves, if this
    /// resolver can make one.
    fn invite_self(&self, _who: &PersonId) -> Option<String> {
        None
    }
}

pub(crate) fn bearer(headers: &HeaderMap) -> Option<&str> {
    let mut values = headers.get_all(header::AUTHORIZATION).iter();
    let (scheme, token) = values.next()?.to_str().ok()?.split_once(' ')?;
    let token = token.trim_start_matches(' ');
    (values.next().is_none()
        && scheme.eq_ignore_ascii_case("Bearer")
        && !token.is_empty()
        && !token.bytes().any(|b| b.is_ascii_whitespace()))
    .then_some(token)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bearer_is_case_insensitive_and_unambiguous() {
        let mut headers = HeaderMap::new();
        assert_eq!(bearer(&headers), None);
        for bad in ["Basic key", "Bearer", "Bearer two words"] {
            headers.insert(header::AUTHORIZATION, bad.parse().unwrap());
            assert_eq!(bearer(&headers), None);
        }
        headers.insert(header::AUTHORIZATION, "bEaReR  key".parse().unwrap());
        assert_eq!(bearer(&headers), Some("key"));
        headers.append(header::AUTHORIZATION, "Bearer other".parse().unwrap());
        assert_eq!(bearer(&headers), None);
    }
}
