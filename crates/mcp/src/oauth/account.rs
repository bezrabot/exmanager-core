//! First-party login and enrollment, shared by the matters page and OAuth consent.
mod passwords;
mod records;

use super::browser::{escape, page, same_origin};
use super::http::unavailable;
use super::web::browser_key;
use super::{OAuth, now, secret};
use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use records::{ENROLL, LOGIN, PASSKEY};
use rusqlite::{Error, Result};
use serde::Serialize;
use serde_json::Value;
use uuid::Uuid;
use webauthn_rs::prelude::*;

const CHALLENGE_SECONDS: i64 = 120;
const MAX_PASSKEYS: usize = 10;
const DENIED: StatusCode = StatusCode::UNAUTHORIZED;

pub(crate) const SIGN_IN: &str = r#"<form id="credential-login" method="post" action="/account/password/login">
<label>Имя для входа <input name="person" required autocomplete="username"></label>
<button id="use-passkey" type="button">Войти с ключом доступа (например, Touch ID)</button>
<label>Пароль, если вы его задали <input name="password" type="password" autocomplete="current-password"></label>
<button type="submit">Войти с паролем</button>
<p role="status" id="account-status"></p></form><script src="/account.js" defer></script>"#;

pub(super) async fn script() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("account/browser.js"),
    )
}

pub(super) async fn settings(State(oauth): State<OAuth>, headers: HeaderMap) -> Response {
    match oauth.web_person(&headers) {
        Ok(Some(person)) => page(&format!(
            r#"<h2>Способы входа</h2><p>Ваше имя для входа: <bdi>{}</bdi></p>
            <p>Ключ доступа позволяет войти с отпечатком пальца, лицом или кодом устройства. Пароль задавать необязательно.</p>
            <button type="button" id="add-passkey">Добавить ключ доступа</button>
            <button type="button" id="remove-passkeys">Удалить все ключи доступа</button>
            <form id="set-password" method="post" action="/account/password/set">
              <input name="person" hidden autocomplete="username" value="{}">
              <label>Новый пароль (не менее 12 символов)
                <input type="password" name="password" required minlength="12" maxlength="256" autocomplete="new-password">
              </label><button type="submit">Сохранить пароль</button>
            </form>
            <button type="button" id="remove-password">Удалить пароль</button>
            <p role="status" id="account-status"></p><p><a href="/">Вернуться к делам</a></p>
            {}<script src="/account.js" defer></script>"#,
            escape(&person.0), escape(&person.0), super::friends::approval_link(&oauth, &person.0)
        )).into_response(),
        Ok(None) => Redirect::to("/").into_response(),
        Err(_) => unavailable(),
    }
}

pub(super) async fn submit(
    State(oauth): State<OAuth>,
    Path(operation): Path<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if !same_origin(&oauth, &headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    tokio::task::spawn_blocking(move || {
        let request = Request {
            oauth: &oauth,
            headers: &headers,
        };
        request
            .run(&operation, body)
            .unwrap_or_else(|_| unavailable())
    })
    .await
    .unwrap_or_else(|_| unavailable())
}

struct Request<'a> {
    oauth: &'a OAuth,
    headers: &'a HeaderMap,
}

impl Request<'_> {
    fn run(&self, operation: &str, body: Value) -> Result<Response> {
        match operation {
            "passkey/enroll/start" => self.enroll_start(),
            "passkey/enroll/finish" => self.enroll_finish(body),
            "passkey/login/start" => self.login_start(&body),
            "passkey/login/finish" => self.login_finish(body),
            "passkey/remove" => self.remove(&[PASSKEY, ENROLL, LOGIN]),
            "password/remove" => self.remove(&[records::PASSWORD]),
            "password/set" => self.password_set(&body),
            "password/login" => self.password_login(&body),
            _ => Ok(StatusCode::NOT_FOUND.into_response()),
        }
    }

    fn remove(&self, kinds: &[&str]) -> Result<Response> {
        let current = now();
        self.oauth.0.store.write(current, |tx| {
            let Some(person) = self.oauth.web_owner(tx, self.headers, current)? else {
                return Ok(DENIED.into_response());
            };
            records::remove(tx, &person, kinds)?;
            Ok(StatusCode::NO_CONTENT.into_response())
        })
    }

    fn webauthn(&self) -> Result<Webauthn> {
        let origin = Url::parse(self.oauth.issuer()).map_err(|_| Error::InvalidQuery)?;
        let host = origin.host_str().ok_or(Error::InvalidQuery)?;
        WebauthnBuilder::new(host, &origin)
            .and_then(|b| {
                b.rp_name("ExManager")
                    .timeout(std::time::Duration::from_secs(CHALLENGE_SECONDS as u64))
                    .build()
            })
            .map_err(|_| Error::InvalidQuery)
    }

    fn challenge_cookie_name(&self) -> &'static str {
        if self.oauth.issuer().starts_with("https://") {
            "__Host-exmanager-challenge"
        } else {
            "exmanager-challenge"
        }
    }

    fn save_challenge(
        &self,
        conn: &rusqlite::Connection,
        owner: &str,
        kind: &str,
        current: i64,
        state: &impl Serialize,
        options: impl Serialize,
    ) -> Result<Response> {
        let key = secret().map_err(|_| Error::InvalidQuery)?;
        let name = self.challenge_cookie_name();
        if let Some(previous) = browser_key(name, self.headers) {
            records::take(conn, ENROLL, previous.as_bytes(), current)?;
            records::take(conn, LOGIN, previous.as_bytes(), current)?;
        }
        records::put(
            conn,
            kind,
            key.as_bytes(),
            owner,
            current + CHALLENGE_SECONDS,
            &records::json(state)?,
        )?;
        let secure = if name.starts_with("__Host-") {
            "; Secure"
        } else {
            ""
        };
        let mut cookie = HeaderValue::from_str(&format!(
            "{name}={key}; Path=/; HttpOnly; SameSite=Strict; Max-Age={CHALLENGE_SECONDS}{secure}"
        ))
        .map_err(|_| Error::InvalidQuery)?;
        cookie.set_sensitive(true);
        Ok(([(header::SET_COOKIE, cookie)], Json(options)).into_response())
    }

    fn take_challenge(&self, kind: &str) -> Result<Option<(String, String)>> {
        let Some(key) = browser_key(self.challenge_cookie_name(), self.headers) else {
            return Ok(None);
        };
        let current = now();
        self.oauth.0.store.write(current, |tx| {
            records::take(tx, kind, key.as_bytes(), current)
        })
    }

    fn enroll_start(&self) -> Result<Response> {
        let current = now();
        self.oauth.0.store.write(current, |tx| {
            let (Some(person), Some(session)) = (
                self.oauth.web_owner(tx, self.headers, current)?,
                self.oauth.web_key(self.headers),
            ) else {
                return Ok(DENIED.into_response());
            };
            let keys = records::passkeys(tx, &person)?;
            if keys.len() >= MAX_PASSKEYS {
                return Ok(StatusCode::CONFLICT.into_response());
            }
            let ids = keys
                .into_iter()
                .map(|k| k.cred_id().clone())
                .collect::<Vec<_>>();
            let user = Uuid::from_bytes(
                records::id(PASSKEY, person.as_bytes())[..16]
                    .try_into()
                    .unwrap(),
            );
            let (options, state) = self
                .webauthn()?
                .start_passkey_registration(user, &person, &person, Some(ids))
                .map_err(|_| Error::InvalidQuery)?;
            self.save_challenge(
                tx,
                &person,
                ENROLL,
                current,
                &(records::id(ENROLL, session.as_bytes()), state),
                options,
            )
        })
    }

    fn enroll_finish(&self, body: Value) -> Result<Response> {
        let Some((person, saved)) = self.take_challenge(ENROLL)? else {
            return Ok(DENIED.into_response());
        };
        let (session_hash, state): ([u8; 32], PasskeyRegistration) = saved_state(&saved)?;
        if self
            .oauth
            .web_key(self.headers)
            .is_none_or(|key| records::id(ENROLL, key.as_bytes()) != session_hash)
        {
            return Ok(DENIED.into_response());
        }
        let Ok(credential) = serde_json::from_value(body) else {
            return Ok(StatusCode::BAD_REQUEST.into_response());
        };
        let Ok(passkey) = self
            .webauthn()?
            .finish_passkey_registration(&credential, &state)
        else {
            return Ok(DENIED.into_response());
        };
        let current = now();
        self.oauth.0.store.write(current, |tx| {
            if self.oauth.web_owner(tx, self.headers, current)?.as_deref() != Some(&person) {
                return Ok(DENIED.into_response());
            }
            if records::passkeys(tx, &person)?.len() >= MAX_PASSKEYS {
                return Ok(StatusCode::CONFLICT.into_response());
            }
            records::put(
                tx,
                PASSKEY,
                passkey.cred_id().as_ref(),
                &person,
                i64::MAX,
                &records::json(&passkey)?,
            )?;
            Ok(StatusCode::NO_CONTENT.into_response())
        })
    }

    fn login_start(&self, body: &Value) -> Result<Response> {
        let Some(person) = person_field(body) else {
            return Ok(DENIED.into_response());
        };
        let current = now();
        self.oauth.0.store.write(current, |tx| {
            let keys = records::passkeys(tx, person)?;
            if keys.is_empty() {
                return Ok(DENIED.into_response());
            }
            let (options, state) = self
                .webauthn()?
                .start_passkey_authentication(&keys)
                .map_err(|_| Error::InvalidQuery)?;
            self.save_challenge(tx, person, LOGIN, current, &state, options)
        })
    }

    fn login_finish(&self, body: Value) -> Result<Response> {
        let Some((person, saved)) = self.take_challenge(LOGIN)? else {
            return Ok(DENIED.into_response());
        };
        let state = saved_state(&saved)?;
        let Ok(credential) = serde_json::from_value(body) else {
            return Ok(StatusCode::BAD_REQUEST.into_response());
        };
        let Ok(authenticated) = self
            .webauthn()?
            .finish_passkey_authentication(&credential, &state)
        else {
            return Ok(DENIED.into_response());
        };
        let current = now();
        let token = secret().map_err(|_| Error::InvalidQuery)?;
        self.oauth.0.store.write(current, |tx| {
            let id = authenticated.cred_id().as_ref();
            // The challenge may have started before an administrator revoked the account.
            let Some(key) = records::get(tx, PASSKEY, id, &person)? else {
                return Ok(DENIED.into_response());
            };
            let mut key: Passkey = saved_state(&key)?;
            match key.update_credential(&authenticated) {
                Some(true) => {
                    records::put(tx, PASSKEY, id, &person, i64::MAX, &records::json(&key)?)?
                }
                Some(false) => {}
                None => return Ok(DENIED.into_response()),
            }
            let cookie = self
                .oauth
                .start_web(tx, self.headers, &token, &person, current)?;
            Ok(signed_in(cookie))
        })
    }
}

fn saved_state<T: serde::de::DeserializeOwned>(data: &str) -> Result<T> {
    serde_json::from_str(data).map_err(|_| Error::InvalidQuery)
}

fn signed_in(cookie: HeaderValue) -> Response {
    (StatusCode::NO_CONTENT, [(header::SET_COOKIE, cookie)]).into_response()
}

fn person_field(body: &Value) -> Option<&str> {
    body.get("person")?
        .as_str()
        .filter(|s| !s.trim().is_empty() && !s.chars().any(char::is_control))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn login_keeps_the_exact_person_id_but_rejects_empty_or_control_characters() {
        let fields = json!({"person":"invented account"});
        assert_eq!(person_field(&fields), Some("invented account"));
        for missing in [
            json!({}),
            json!({"person":" "}),
            json!({"person":"invented\nperson"}),
        ] {
            assert_eq!(person_field(&missing), None);
        }
    }

    #[test]
    fn invalid_saved_state_is_not_a_valid_credential() {
        assert!(saved_state::<Passkey>("{}").is_err());
    }
}
