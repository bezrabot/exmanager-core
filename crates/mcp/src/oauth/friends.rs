//! A browser-bound request, a distinct human approval, then normal OAuth consent.
pub(super) mod records;

use super::{OAuth, browser, hash, http::unavailable, now, secret, web};
use axum::{
    Form,
    extract::State,
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Redirect, Response},
};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, HashMap},
    io::{self, Write},
    path::PathBuf,
    process::{Command, Stdio},
};

const COOKIE: &str = "exmanager-friend";
const SECURE_COOKIE: &str = "__Host-exmanager-friend";

pub(super) struct Settings {
    helper: PathBuf,
    inviters: Vec<String>,
}

impl OAuth {
    /// Explicit operator opt-in. The helper is an operator-controlled executable
    /// that opens an encrypted vault for an ID, reading the key only from stdin.
    pub fn with_friend_registration(
        mut self,
        helper: PathBuf,
        inviters: Vec<String>,
    ) -> io::Result<Self> {
        if !helper.is_absolute() || !helper.is_file() || inviters.is_empty() {
            return Err(io::Error::other(
                "friend registration requires an absolute vault helper and explicit inviter IDs",
            ));
        }
        let settings = std::sync::Arc::get_mut(&mut self.0).ok_or_else(|| {
            io::Error::other("configure friend registration before sharing OAuth")
        })?;
        settings.friends = Some(Settings { helper, inviters });
        Ok(self)
    }
}

fn cookie_name(secure: bool) -> &'static str {
    if secure { SECURE_COOKIE } else { COOKIE }
}

fn request_cookie(secure: bool, key: Option<&str>) -> HeaderValue {
    let extra = if secure { "; Secure" } else { "" };
    let age = if key.is_some() {
        "; Max-Age=900"
    } else {
        "; Max-Age=0"
    };
    let key = key.unwrap_or_default();
    let mut value = HeaderValue::from_str(&format!(
        "{}={key}; Path=/; HttpOnly; SameSite=Strict{extra}{age}",
        cookie_name(secure)
    ))
    .expect("only server-generated URL-safe secrets become cookies");
    value.set_sensitive(true);
    value
}

fn valid_approval(code: &str, key: &str) -> bool {
    code.len() == 16
        && code
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        && (24..=256).contains(&key.len())
        && key.bytes().all(|b| b.is_ascii_graphic())
}

fn request_query(fields: &HashMap<String, String>) -> String {
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    query.extend_pairs(fields.iter().collect::<BTreeMap<_, _>>());
    query.finish()
}

fn retry() -> Response {
    (
        StatusCode::CONFLICT,
        browser::page("<p>Запрос ещё не подтверждён, истёк или открыт в другом браузере. Если вы ждёте подтверждения, вернитесь назад и повторите попытку.</p>"),
    )
        .into_response()
}

pub(super) fn button(oauth: &OAuth, signed_in: bool, inputs: &str) -> String {
    if signed_in || oauth.0.friends.is_none() {
        return String::new();
    }
    format!(
        r#"<form method="post" action="/authorize">{inputs}
        <p>Ваши дела не видны другим пользователям. Владелец сервера технически может прочитать данные открытого хранилища.</p>
        <button name="space" value="start">Создать своё пространство</button></form>"#
    )
}

pub(super) fn handle(
    oauth: &OAuth,
    headers: &HeaderMap,
    action: &str,
    fields: &HashMap<String, String>,
) -> Response {
    if oauth.0.friends.is_none() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let secure = oauth.issuer().starts_with("https://");
    let query = request_query(fields);
    let digest = hash(query.as_bytes());
    let current = now();
    let Ok(token) = secret() else {
        return unavailable();
    };
    match action {
        "start" => {
            let Ok(reference) = secret() else {
                return unavailable();
            };
            let code = &reference[..16];
            let result = oauth.0.store.write(current, |tx| {
                if oauth.web_owner(tx, headers, current)?.is_some() {
                    return Ok(StatusCode::CONFLICT);
                }
                records::start(tx, &hash(token.as_bytes()), code, &digest, current)
            });
            match result {
                Ok(StatusCode::OK) => {
                    let inputs = browser::form_inputs(fields);
                    (
                        [(header::SET_COOKIE, request_cookie(secure, Some(&token)))],
                        browser::page(&format!(
                            r#"<p>Сообщите этот код знакомому участнику с правом приглашать: <code>{code}</code>. Код действует 15 минут. Не закрывайте эту вкладку.</p>
                            <form method="post" action="/authorize">{inputs}
                            <button name="space" value="finish">Мне подтвердили регистрацию</button></form>"#
                        )),
                    )
                        .into_response()
                }
                Ok(StatusCode::TOO_MANY_REQUESTS) => limited(),
                Ok(_) => retry(),
                Err(_) => unavailable(),
            }
        }
        "finish" => {
            let Some(key) = web::browser_key(cookie_name(secure), headers) else {
                return retry();
            };
            let result = oauth.0.store.write(current, |tx| {
                if oauth.web_owner(tx, headers, current)?.is_some() {
                    return Ok(None);
                }
                let Some(person) = records::claim(tx, &hash(key.as_bytes()), &digest, current)?
                else {
                    return Ok(None);
                };
                oauth
                    .start_web(tx, headers, &token, &person, current)
                    .map(Some)
            });
            match result {
                Ok(Some(web)) => {
                    let mut response = Redirect::to(&format!("/authorize?{query}")).into_response();
                    response.headers_mut().append(header::SET_COOKIE, web);
                    response
                        .headers_mut()
                        .append(header::SET_COOKIE, request_cookie(secure, None));
                    response
                }
                Ok(None) => retry(),
                Err(_) => unavailable(),
            }
        }
        _ => StatusCode::BAD_REQUEST.into_response(),
    }
}

fn limited() -> Response {
    (
        StatusCode::TOO_MANY_REQUESTS,
        browser::page("<p>Достигнут лимит регистрации. Повторите попытку позже.</p>"),
    )
        .into_response()
}

pub(super) fn approval_link(oauth: &OAuth, person: &str) -> &'static str {
    if oauth
        .0
        .friends
        .as_ref()
        .is_some_and(|s| s.inviters.iter().any(|id| id == person))
    {
        r#"<p><a href="/friend/approve">Подтвердить регистрацию друга</a></p>"#
    } else {
        ""
    }
}

pub(super) async fn approval_page(State(oauth): State<OAuth>, headers: HeaderMap) -> Response {
    match oauth.web_person(&headers) {
        Ok(Some(person)) if !approval_link(&oauth, &person.0).is_empty() => browser::page(
            r#"<p>Подтверждайте только код, который вам лично сообщил знакомый. Друг получит отдельное пустое хранилище, без доступа к вашим делам.</p>
            <p>Сохраните уникальный случайный ключ этого хранилища вне сервера. После перезагрузки его вводит администратор.</p>
            <form method="post" autocomplete="off">
            <label>Код друга <input name="code" required minlength="16" maxlength="16"></label>
            <label>Ключ хранилища (не менее 24 знаков без пробелов)
                <input type="password" name="key" required minlength="24" maxlength="256"></label>
            <button type="submit">Подтвердить и открыть пустое хранилище</button></form>"#,
        ).into_response(),
        Ok(_) => StatusCode::FORBIDDEN.into_response(),
        Err(_) => unavailable(),
    }
}

#[derive(Deserialize)]
pub(super) struct Approval {
    code: String,
    key: String,
}

pub(super) async fn approve(
    State(oauth): State<OAuth>,
    headers: HeaderMap,
    Form(form): Form<Approval>,
) -> Response {
    if !browser::same_origin(&oauth, &headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Some(settings) = &oauth.0.friends else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !valid_approval(&form.code, &form.key) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let current = now();
    let reserved = oauth.0.store.write(current, |tx| {
        let Some(inviter) = oauth
            .web_owner(tx, &headers, current)?
            .filter(|person| settings.inviters.contains(person))
        else {
            return Ok(records::Reservation::Forbidden);
        };
        records::reserve(tx, &form.code, &inviter, current)
    });
    let person = format!("friend-{}", form.code);
    match reserved {
        Ok(records::Reservation::Forbidden) => return StatusCode::FORBIDDEN.into_response(),
        Ok(records::Reservation::Missing) => return retry(),
        Ok(records::Reservation::Limited) => return limited(),
        Ok(records::Reservation::Ready) => return approved(&person),
        Ok(records::Reservation::Run) => {}
        Err(_) => return unavailable(),
    }
    let helper = settings.helper.clone();
    let id = person.clone();
    let opened = tokio::task::spawn_blocking(move || provision(helper, &id, &form.key)).await;
    if !matches!(opened, Ok(Ok(()))) {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            browser::page("<p>Хранилище не открылось. Проверьте ключ и повторите с тем же кодом. Доступ пока не выдан.</p>"),
        ).into_response();
    }
    let current = now();
    match oauth
        .0
        .store
        .write(current, |tx| records::complete(tx, &form.code, current))
    {
        Ok(true) => approved(&person),
        Ok(false) => retry(),
        Err(_) => unavailable(),
    }
}

fn approved(person: &str) -> Response {
    browser::page(&format!(
        "<p>Регистрация подтверждена. Имя хранилища: <bdi>{person}</bdi>. Друг может продолжить в исходной вкладке.</p>"
    )).into_response()
}

fn provision(helper: PathBuf, person: &str, key: &str) -> io::Result<()> {
    let mut child = Command::new(helper)
        .args(["provision-friend", person])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let result = writeln!(child.stdin.take().expect("piped stdin"), "{key}");
    let status = child.wait()?;
    result?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other("vault could not be opened"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_and_code_are_safe_single_lines() {
        let key = "a".repeat(24);
        assert!(valid_approval("a_b-cdef12345678", &key));
        assert!(!valid_approval("a/b-cdef12345678", &key));
        assert!(!valid_approval("a_b-cdef12345678", &format!("{key}\n")));
        assert!(!valid_approval("a_b-cdef12345678", "short"));
    }

    #[test]
    fn request_binding_is_order_independent_but_covers_every_field() {
        let a = HashMap::from([
            ("state".into(), "x &".into()),
            ("client_id".into(), "a".into()),
        ]);
        let mut b = a.clone();
        assert_eq!(request_query(&a), "client_id=a&state=x+%26");
        assert_eq!(request_query(&a), request_query(&b));
        b.insert("state".into(), "x".into());
        assert_ne!(request_query(&a), request_query(&b));
    }

    #[test]
    fn request_cookie_is_host_scoped_expiring_and_http_only() {
        let value = request_cookie(true, Some(&"a".repeat(43)));
        let text = value.to_str().unwrap();
        assert!(text.starts_with("__Host-exmanager-friend="));
        assert!(text.contains("Path=/; HttpOnly; SameSite=Strict; Secure; Max-Age=900"));
        assert!(value.is_sensitive());
        assert!(
            request_cookie(true, None)
                .to_str()
                .unwrap()
                .ends_with("Max-Age=0")
        );
    }
}
