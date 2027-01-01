//! Browser-only invitation transport. A fragment keeps the invitation out of
//! HTTP URLs and referrers; an explicit same-origin POST stages it in a
//! session cookie. Only consent to a valid OAuth request spends it.
use super::http::{failure, unavailable};
use super::store::Store;
use super::{OAuth, now, valid_secret};
use axum::Form;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use std::collections::HashMap;

pub(super) fn page(inner: &str) -> Html<String> {
    Html(format!(
        "<!doctype html><html lang=\"en\"><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <title>ExManager</title><main><h1>ExManager</h1>{inner}</main></html>"
    ))
}

pub(super) async fn invite_page() -> Html<String> {
    page(
        r#"<p lang="en">Open this invitation in the browser your MCP client uses.</p>
        <p lang="ru">Откройте приглашение в том же браузере, который использует ваш клиент MCP.</p>
        <form method="post" action="/signin">
          <input type="hidden" name="invitation">
          <button type="submit" disabled>Use for MCP / Подключить MCP</button>
          <button type="submit" formaction="/page/sign-in" disabled>Open matters / Открыть дела</button>
        </form>
        <p lang="en">You can also paste the whole invitation link on the sign-in page.</p>
        <p lang="ru">Можно также вставить ссылку целиком на странице входа.</p>
        <script src="/signin.js" defer></script>"#,
    )
}

pub(super) async fn script() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        r#"const key = location.hash.slice(1);
if (/^[A-Za-z0-9_-]{43}$/.test(key)) {
  history.replaceState(null, "", "/signin");
  document.querySelector("input").value = key;
  document.querySelectorAll("button").forEach(button => button.disabled = false);
}"#,
    )
}

pub(crate) fn same_origin(oauth: &OAuth, headers: &HeaderMap) -> bool {
    let mut origins = headers.get_all(header::ORIGIN).iter();
    origins
        .next()
        .is_some_and(|origin| origin == oauth.0.issuer.as_str())
        && origins.next().is_none()
}

fn cookie_name(oauth: &OAuth) -> &'static str {
    if oauth.0.issuer.starts_with("https://") {
        "__Host-exmanager-invite"
    } else {
        "exmanager-invite"
    }
}

fn cookie(oauth: &OAuth, value: &str, clear: bool) -> Option<HeaderValue> {
    let secure = if oauth.0.issuer.starts_with("https://") {
        "; Secure"
    } else {
        ""
    };
    let age = if clear { "; Max-Age=0" } else { "" };
    let mut header = HeaderValue::from_str(&format!(
        "{}={value}; Path=/; HttpOnly; SameSite=Strict{secure}{age}",
        cookie_name(oauth),
    ))
    .ok()?;
    header.set_sensitive(true);
    Some(header)
}

pub(super) fn clear_cookie(oauth: &OAuth, response: &mut Response) {
    if let Some(value) = cookie(oauth, "", true) {
        response.headers_mut().insert(header::SET_COOKIE, value);
    }
}

fn from_browser<'a>(
    prefix: &str,
    pasted: Option<&'a str>,
    cookies: Option<&'a str>,
    name: &str,
) -> Option<&'a str> {
    if let Some(input) = pasted.map(str::trim).filter(|s| !s.is_empty()) {
        return pasted_key(prefix, input);
    }
    let mut found = cookies?.split(';').filter_map(|pair| {
        let (key, value) = pair.trim().split_once('=')?;
        (key == name).then_some(value)
    });
    let candidate = found.next().filter(|v| valid_secret(v))?;
    found.next().is_none().then_some(candidate)
}

pub(super) fn pasted_key<'a>(prefix: &str, input: &'a str) -> Option<&'a str> {
    input
        .trim()
        .strip_prefix(prefix)
        .filter(|key| valid_secret(key))
}

pub(super) fn invitation_key(
    oauth: &OAuth,
    pasted: Option<&str>,
    headers: &HeaderMap,
) -> Option<String> {
    from_browser(
        &format!("{}/signin#", oauth.0.issuer),
        pasted,
        headers.get(header::COOKIE).and_then(|v| v.to_str().ok()),
        cookie_name(oauth),
    )
    .map(str::to_owned)
}

#[derive(serde::Deserialize)]
pub(super) struct Stage {
    invitation: String,
}

pub(super) async fn stage(
    State(oauth): State<OAuth>,
    headers: HeaderMap,
    form: Result<Form<Stage>, axum::extract::rejection::FormRejection>,
) -> Response {
    let Ok(Form(form)) = form else {
        return failure("invalid_request");
    };
    if !same_origin(&oauth, &headers) || !valid_secret(&form.invitation) {
        return failure("invalid_request");
    }
    let found = oauth
        .0
        .store
        .connection()
        .and_then(|conn| Store::invitation_owner(&conn, &form.invitation, now()));
    match found {
        Ok(Some(_)) => {
            let Some(cookie) = cookie(&oauth, &form.invitation, false) else {
                return unavailable();
            };
            ([(header::SET_COOKIE, cookie)], page(
                r#"<p lang="en">The invitation is ready. Return to the client’s ExManager sign-in tab and choose Continue.</p>
                   <p lang="ru">Приглашение готово. Вернитесь на вкладку входа в ExManager и нажмите «Продолжить».</p>"#,
            )).into_response()
        }
        Ok(None) => invalid_invitation(),
        Err(_) => unavailable(),
    }
}

pub(super) fn invalid_invitation() -> Response {
    (StatusCode::BAD_REQUEST, page(
        r#"<p lang="en">This invitation is missing, used or expired. Go back and paste a new invitation link.</p>
           <p lang="ru">Приглашение не указано, уже использовано или просрочено. Вернитесь назад и вставьте новую ссылку.</p>"#,
    )).into_response()
}

pub(super) fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

pub(super) fn invalid_session() -> Response {
    (StatusCode::UNAUTHORIZED, page(
        "<p lang=ru>Сеанс закончился или изменился. Вернитесь назад, обновите страницу и войдите снова.</p>",
    )).into_response()
}

pub(super) fn form_inputs(query: &HashMap<String, String>) -> String {
    query
        .iter()
        .map(|(key, value)| {
            format!(
                "<input type=\"hidden\" name=\"{}\" value=\"{}\">",
                escape(key),
                escape(value),
            )
        })
        .collect()
}

pub(super) fn consent(
    oauth: &OAuth,
    name: &str,
    redirect: &str,
    query: &HashMap<String, String>,
    person: Option<&str>,
) -> Response {
    let inputs = form_inputs(query);
    let registration = super::friends::button(oauth, person.is_some(), &inputs);
    let Ok(destination) = url::Url::parse(redirect) else {
        return failure("invalid_request");
    };
    let origin = destination.origin().ascii_serialization();
    let Ok(policy) = HeaderValue::from_str(&format!(
        "default-src 'none'; script-src 'self'; connect-src 'self'; form-action 'self' {origin}; frame-ancestors 'none'; base-uri 'none'",
    )) else {
        return failure("invalid_request");
    };
    let session = match person {
        Some(person) => format!(
            r#"<form method="post" action="/authorize">{inputs}
            <p>Вы вошли как <bdi>{person}</bdi>. <a href="/account" target="_blank" rel="noopener">Настроить ключ доступа для следующих входов</a>.</p>
            <button type="submit" name="use_session" value="{person}">Разрешить доступ приложению</button>
            </form>"#,
            person = escape(person)
        ),
        None => super::account::SIGN_IN.into(),
    };
    ([(header::CONTENT_SECURITY_POLICY, policy)], page(&format!(
        r#"<p lang="en">Continue only if you started this connection. The app below will be able to work with your ExManager matters.</p>
            <p lang="ru">Продолжайте, только если вы сами начали подключение. Приложение ниже сможет работать с вашими делами в ExManager.</p>
            <p><b>{}</b><br><bdi>{}</bdi></p>
            {session}
            {registration}
            <form method="post" action="/authorize" autocomplete="off">
            {inputs}
            <label for="invitation">Invitation link / Ссылка-приглашение</label>
            <input id="invitation" type="password" name="invitation" maxlength="2048">
            <p lang="en">Leave blank if you already opened and accepted the invitation in this browser.</p>
            <p lang="ru">Оставьте поле пустым, если вы уже открыли и приняли приглашение в этом браузере.</p>
            <button type="submit">Continue / Продолжить</button>
            </form>"#, escape(name), escape(&origin),
    ))).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_local_invitation_link_or_one_cookie_supplies_the_key() {
        let key = "a".repeat(43);
        let prefix = "https://mcp.test/signin#";
        let good = format!("{prefix}{key}");
        let other = format!("https://other.test/signin#{key}");
        let jar = format!("x=test; inv={key}");
        assert_eq!(
            from_browser(prefix, Some(&good), None, "inv"),
            Some(key.as_str())
        );
        assert_eq!(from_browser(prefix, Some(&other), Some(&jar), "inv"), None);
        assert_eq!(
            from_browser(prefix, Some(" "), Some(&jar), "inv"),
            Some(key.as_str())
        );
        assert_eq!(
            from_browser(prefix, None, Some(&format!("{jar}; inv={key}")), "inv"),
            None
        );
    }

    #[test]
    fn strings_cannot_inject_form_elements() {
        assert_eq!(escape(r#"<&'>"#), "&lt;&amp;&#39;&gt;");
        assert_eq!(escape("\""), "&quot;");
    }
}
