use super::records::{self, PASSWORD};
use super::{DENIED, Request, person_field, signed_in};
use crate::oauth::{now, secret};
use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier, password_hash::SaltString};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use rusqlite::{Error, Result};
use serde_json::Value;

fn password_field(body: &Value) -> Option<&str> {
    body.get("password")?
        .as_str()
        .filter(|s| s.len() <= 1024 && (12..=256).contains(&s.chars().count()))
}

fn encode(password: &str, salt: &SaltString) -> Result<String> {
    Argon2::default()
        .hash_password(password.as_bytes(), salt)
        .map(|phc| phc.to_string())
        .map_err(|_| Error::InvalidQuery)
}

fn matches(password: &str, encoded: &str) -> bool {
    PasswordHash::new(encoded).is_ok_and(|hash| {
        Argon2::default()
            .verify_password(password.as_bytes(), &hash)
            .is_ok()
    })
}

impl Request<'_> {
    pub(super) fn password_set(&self, body: &Value) -> Result<Response> {
        let Some(password) = password_field(body) else {
            return Ok(StatusCode::BAD_REQUEST.into_response());
        };
        let Some(person) = self
            .oauth
            .web_person(self.headers)
            .map_err(|_| Error::InvalidQuery)?
        else {
            return Ok(DENIED.into_response());
        };
        let mut salt = [0; 16];
        getrandom::fill(&mut salt).map_err(|_| Error::InvalidQuery)?;
        let salt = SaltString::encode_b64(&salt).map_err(|_| Error::InvalidQuery)?;
        let encoded = encode(password, &salt)?;
        let current = now();
        self.oauth.0.store.write(current, |tx| {
            if self.oauth.web_owner(tx, self.headers, current)?.as_deref() != Some(&person.0) {
                return Ok(DENIED.into_response());
            }
            records::put(
                tx,
                PASSWORD,
                person.0.as_bytes(),
                &person.0,
                i64::MAX,
                &encoded,
            )?;
            Ok(StatusCode::NO_CONTENT.into_response())
        })
    }

    pub(super) fn password_login(&self, body: &Value) -> Result<Response> {
        let (Some(person), Some(password)) = (person_field(body), password_field(body)) else {
            return Ok(DENIED.into_response());
        };
        let current = now();
        let (allowed, encoded) = self.oauth.0.store.write(current, |tx| {
            if !records::attempt(tx, person, current)? {
                return Ok((false, None));
            }
            Ok((true, records::get(tx, PASSWORD, person.as_bytes(), person)?))
        })?;
        if !allowed {
            return Ok((StatusCode::TOO_MANY_REQUESTS, [("retry-after", "60")]).into_response());
        }
        let Some(encoded) = encoded else {
            // Same cost for an unknown account or one with no password.
            Argon2::default()
                .hash_password_into(password.as_bytes(), b"no-password-salt", &mut [0; 32])
                .map_err(|_| Error::InvalidQuery)?;
            return Ok(DENIED.into_response());
        };
        if !matches(password, &encoded) {
            return Ok(DENIED.into_response());
        }
        let current = now();
        let token = secret().map_err(|_| Error::InvalidQuery)?;
        self.oauth.0.store.write(current, |tx| {
            if records::get(tx, PASSWORD, person.as_bytes(), person)?.as_ref() != Some(&encoded) {
                return Ok(DENIED.into_response());
            }
            let cookie = self
                .oauth
                .start_web(tx, self.headers, &token, person, current)?;
            Ok(signed_in(cookie))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn accepts_passphrases_without_trimming_and_rejects_out_of_range_inputs() {
        let phrase = "   invented phrase   ";
        assert_eq!(password_field(&json!({"password":phrase})), Some(phrase));
        assert!(password_field(&json!({"password":"too short"})).is_none());
        assert!(password_field(&json!({"password":"a".repeat(257)})).is_none());
    }

    #[test]
    fn argon2id_round_trip_with_invented_fixture() {
        let salt = SaltString::encode_b64(b"invented-test-salt").unwrap();
        let password = "invented passphrase";
        let phc = encode(password, &salt).unwrap();
        assert!(phc.starts_with("$argon2id$"));
        assert!(matches(password, &phc));
        assert!(!matches("different passphrase", &phc));
        assert!(!matches(password, "invalid state"));
    }
}
