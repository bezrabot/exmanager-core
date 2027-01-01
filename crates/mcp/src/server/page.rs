//! HTTP adapter for the first-party page. The caller comes solely from OAuth.

mod chats;
mod create;
mod firm;
mod model;
mod render;
mod views;
mod words;

use crate::book::{Change, Refusal};
use crate::callers::OAuth;
use crate::files::{Files, preferences::Preferences};
use axum::extract::{DefaultBodyLimit, Query, Request, State};
use axum::middleware::Next;
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Form, Router};
use exmanager_core::{Millis, matters};
use http::{HeaderMap, HeaderValue, StatusCode, header};
use model::{Tab, minute};
use serde::Deserialize;

#[derive(Clone)]
struct Web {
    files: Files,
    oauth: OAuth,
    now: fn() -> Millis,
}

pub(super) fn routes(files: Files, oauth: OAuth, now: fn() -> Millis) -> Router {
    let web = Web { files, oauth, now };
    Router::new()
        .route("/", get(index))
        .route("/page.css", get(css))
        .route("/page/sign-in", post(sign_in))
        .route("/page/sign-out", post(sign_out))
        .route("/page/new", get(create::show).post(create::save))
        .route("/page/close", post(close))
        .route("/page/undo", post(undo))
        .route("/page/settings", post(settings))
        .route("/page/chats", post(chats::edit))
        .route("/page/firm/invite", post(firm::invite))
        .layer(DefaultBodyLimit::max(16_384))
        .layer(axum::middleware::from_fn_with_state(web.clone(), boundary))
        .with_state(web)
}

async fn boundary(State(web): State<Web>, request: Request, next: Next) -> Response {
    let expected = web.oauth.issuer().split_once("://").map(|(_, host)| host);
    let mut hosts = request.headers().get_all(header::HOST).iter();
    // In HTTP/2 the authority may be present only in the URI.
    let actual = hosts
        .next()
        .and_then(|host| host.to_str().ok())
        .or_else(|| request.uri().authority().map(|value| value.as_str()));
    let mut response = if expected != actual
        || hosts.next().is_some()
        || (request.method() == http::Method::POST && !web.oauth.web_origin(request.headers()))
    {
        problem(
            StatusCode::FORBIDDEN,
            "Этот запрос отклонён. Откройте страницу по её обычной ссылке.",
        )
    } else {
        next.run(request).await
    };
    response.headers_mut().extend([
        (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
        (header::REFERRER_POLICY, HeaderValue::from_static("same-origin")),
        (header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff")),
        (header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(
            "default-src 'none'; style-src 'self'; script-src 'self'; connect-src 'self'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'"
        )),
    ]);
    response
}

async fn css() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
        include_str!("page/style.css"),
    )
}

fn problem(status: StatusCode, text: &str) -> Response {
    (status, Html(render::problem(text))).into_response()
}

fn unavailable() -> Response {
    problem(
        StatusCode::SERVICE_UNAVAILABLE,
        "Данные пока недоступны. Попробуйте открыть страницу ещё раз.",
    )
}

fn refusal(error: Refusal) -> Response {
    match error {
        Refusal::NotFound(_) => problem(StatusCode::NOT_FOUND, "Дело не найдено."),
        Refusal::NotAllowed(_) => problem(StatusCode::FORBIDDEN, "Вы не можете изменить это дело."),
        Refusal::Invalid(_) => problem(
            StatusCode::CONFLICT,
            "Изменение не сохранено. Обновите страницу. Если ничего не изменилось, проверьте, доступна ли личная папка.",
        ),
    }
}

async fn blocking(run: impl FnOnce() -> Response + Send + 'static) -> Response {
    tokio::task::spawn_blocking(run)
        .await
        .unwrap_or_else(|_| unavailable())
}

#[derive(Default, Deserialize)]
struct Selection {
    #[serde(default)]
    tab: Tab,
    #[serde(default)]
    notice: render::Notice,
    matter: Option<String>,
}

async fn index(
    State(web): State<Web>,
    Query(selection): Query<Selection>,
    headers: HeaderMap,
) -> Response {
    blocking(move || {
        let person = match web.oauth.web_person(&headers) {
            Ok(Some(person)) => person,
            Ok(None) => return Html(render::login(None)).into_response(),
            Err(_) => return unavailable(),
        };
        let Ok(mut opened) = web.files.load(&person) else {
            return unavailable();
        };
        let preferences = opened.preferences();
        let now = (web.now)();
        let body = if selection.tab == Tab::Settings && selection.matter.is_none() {
            render::settings(preferences.as_ref().ok())
        } else if selection.tab == Tab::Firm && selection.matter.is_none() {
            let candidates = firm::invite_candidates(&web, &opened, now);
            firm::view(&opened.book, &person, now, &candidates)
        } else {
            let page = model::Page::new(&opened.book, &person, now);
            let offset = preferences.as_ref().map_or(0, |p| p.offset_min);
            let revision = |id: &str| opened.revision(id).ok();
            if let Some(id) = &selection.matter {
                let Some(body) = views::card(selection.tab, &page, id, now, offset, revision)
                else {
                    return problem(StatusCode::NOT_FOUND, "Дело не найдено.");
                };
                body
            } else {
                views::matters(selection.tab, &page, now, offset, revision)
            }
        };
        let chat_controls = opened.chats();
        let body = if selection.matter.is_some() {
            body
        } else if selection.tab == Tab::Settings {
            body + &chats::manage(chat_controls.as_ref().ok())
        } else {
            // The chat list is not part of the MCP matter feed or any model input.
            chat_controls
                .as_ref()
                .map_or_else(|_| String::new(), chats::questions)
                + &body
        };
        opened.report_set_aside();
        Html(render::dashboard(
            selection.tab,
            selection.notice,
            !opened.warnings.is_empty(),
            &body,
        ))
        .into_response()
    })
    .await
}

#[derive(Deserialize)]
struct Invitation {
    invitation: String,
}

async fn sign_in(
    State(web): State<Web>,
    headers: HeaderMap,
    Form(form): Form<Invitation>,
) -> Response {
    blocking(move || {
        // Keep the data check and first sign-in together. The lock order is
        // the same as issuance: files first, then the authorization store.
        let guard = web.files.lock().ok();
        match web
            .oauth
            .web_login(&form.invitation, &headers, |id, issuer| {
                guard.is_some() && firm::approve_redemption(&web, id, issuer)
            }) {
            Ok(Some(cookie)) => ([(header::SET_COOKIE, cookie)], Redirect::to("/")).into_response(),
            Ok(None) => (
                StatusCode::BAD_REQUEST,
                Html(render::login(Some(
                    "Приглашение не найдено, уже использовано или просрочено.",
                ))),
            )
                .into_response(),
            Err(_) => unavailable(),
        }
    })
    .await
}

async fn sign_out(State(web): State<Web>, headers: HeaderMap) -> Response {
    blocking(move || match web.oauth.web_logout(&headers) {
        Ok(cookie) => ([(header::SET_COOKIE, cookie)], Redirect::to("/")).into_response(),
        Err(_) => unavailable(),
    })
    .await
}

async fn command<T: AsRef<str>>(
    web: Web,
    headers: HeaderMap,
    run: impl FnOnce(&mut crate::files::Opened<'_>) -> Result<T, Refusal> + Send + 'static,
) -> Response {
    blocking(move || {
        let person = match web.oauth.web_person(&headers) {
            Ok(Some(person)) => person,
            Ok(None) => {
                return problem(
                    StatusCode::UNAUTHORIZED,
                    "Войдите в ExManager, чтобы сохранить изменение.",
                );
            }
            Err(_) => return unavailable(),
        };
        match web
            .files
            .load(&person)
            .and_then(|mut opened| run(&mut opened))
        {
            Ok(target) => Redirect::to(target.as_ref()).into_response(),
            Err(error) => refusal(error),
        }
    })
    .await
}

#[derive(Deserialize)]
struct Close {
    id: String,
    revision: String,
}

async fn close(State(web): State<Web>, headers: HeaderMap, Form(form): Form<Close>) -> Response {
    command(web, headers, move |opened| {
        let edit = opened.change_matter(
            &form.id,
            Some(&form.revision),
            Change {
                state: Some(matters::State::Done),
                ..Change::default()
            },
        )?;
        // Closing with open steps is allowed by MCP, with a warning.
        Ok(if edit.warnings.is_empty() {
            "/?notice=closed"
        } else {
            "/?notice=closed_with_steps"
        })
    })
    .await
}

async fn undo(State(web): State<Web>, headers: HeaderMap) -> Response {
    command(web, headers, |opened| {
        opened.undo()?;
        Ok("/?notice=undone")
    })
    .await
}

#[derive(Deserialize)]
struct SettingsForm {
    offset_min: i32,
    quiet_start: String,
    quiet_end: String,
    max_per_day: usize,
}

async fn settings(
    State(web): State<Web>,
    headers: HeaderMap,
    Form(form): Form<SettingsForm>,
) -> Response {
    let (Some(quiet_start_min), Some(quiet_end_min)) =
        (minute(&form.quiet_start), minute(&form.quiet_end))
    else {
        return problem(
            StatusCode::BAD_REQUEST,
            "Укажите часы и минуты в формате ЧЧ:ММ.",
        );
    };
    command(web, headers, move |opened| {
        opened.set_preferences(Preferences {
            offset_min: form.offset_min,
            quiet_start_min,
            quiet_end_min,
            max_per_day: form.max_per_day,
        })?;
        Ok("/?tab=settings&notice=saved")
    })
    .await
}
