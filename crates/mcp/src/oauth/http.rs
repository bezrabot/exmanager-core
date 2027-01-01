//! Axum and MCP metadata around oxide-auth's grant flows.
use super::browser;
use super::clients::{self, Authentication, ClientRegistrar};
use super::store::{Ledger, Store};
use super::{OAuth, RESOURCE_METADATA, SCOPE, SERVER_METADATA, now, secret, valid_secret};
use axum::extract::{DefaultBodyLimit, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Form, Json, Router};
use oxide_auth::endpoint::{
    AccessTokenFlow, AuthorizationFlow, OwnerConsent, RefreshFlow, Solicitation,
};
use oxide_auth::frontends::simple::{
    endpoint::{FnSolicitor, Generic, Vacant},
    extensions::{AddonList, Extended, Pkce},
    request::{Body, Request, Response as OxResponse, Status},
};
use oxide_auth::primitives::registrar::Registrar;
use serde_json::json;
use std::collections::HashMap;

pub(crate) fn routes(oauth: OAuth) -> Router {
    Router::new()
        .route(RESOURCE_METADATA, get(protected_resource))
        .route(
            "/.well-known/oauth-protected-resource",
            get(protected_resource),
        )
        .route(SERVER_METADATA, get(server_metadata))
        .route("/register", post(clients::register))
        .route("/authorize", get(authorize_get).post(authorize_post))
        .route("/token", post(token))
        .route("/signin", get(browser::invite_page).post(browser::stage))
        .route("/signin.js", get(browser::script))
        .route(
            "/friend/approve",
            get(super::friends::approval_page).post(super::friends::approve),
        )
        .route("/account", get(super::account::settings))
        .route("/account.js", get(super::account::script))
        .route("/account/{*operation}", post(super::account::submit))
        .layer(DefaultBodyLimit::max(16_384))
        .layer(axum::middleware::from_fn(private_response))
        .with_state(oauth)
}

async fn private_response(request: axum::extract::Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    response.headers_mut().extend([
        (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
        (header::PRAGMA, HeaderValue::from_static("no-cache")),
        (
            header::REFERRER_POLICY,
            HeaderValue::from_static("same-origin"),
        ),
        (
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        ),
    ]);
    response.headers_mut().entry(header::CONTENT_SECURITY_POLICY).or_insert(
        HeaderValue::from_static(
            "default-src 'none'; script-src 'self'; connect-src 'self'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'",
        ),
    );
    response
}

async fn protected_resource(State(oauth): State<OAuth>) -> impl IntoResponse {
    Json(json!({
        "resource": oauth.0.resource,
        "authorization_servers": [oauth.0.issuer],
        "scopes_supported": [SCOPE],
        "bearer_methods_supported": ["header"],
        "resource_name": "ExManager"
    }))
}

async fn server_metadata(State(oauth): State<OAuth>) -> impl IntoResponse {
    let issuer = &oauth.0.issuer;
    Json(json!({
        "issuer": issuer,
        "authorization_endpoint": format!("{issuer}/authorize"),
        "token_endpoint": format!("{issuer}/token"),
        "registration_endpoint": format!("{issuer}/register"),
        "grant_types_supported": ["authorization_code", "refresh_token"],
        "response_types_supported": ["code"],
        "response_modes_supported": ["query"],
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": ["none", "client_secret_basic", "client_secret_post"],
        "client_id_metadata_document_supported": !oauth.0.cimd.is_empty(),
        "authorization_response_iss_parameter_supported": true,
        "scopes_supported": [SCOPE]
    }))
}

pub(super) fn failure(error: &'static str) -> Response {
    (StatusCode::BAD_REQUEST, Json(json!({"error": error}))).into_response()
}

pub(super) fn unavailable() -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(json!({"error": "temporarily_unavailable"})),
    )
        .into_response()
}

type Fields = Vec<(String, String)>;
type Params = HashMap<String, String>;

fn params(fields: Fields) -> Option<Params> {
    let mut result = HashMap::new();
    for (name, value) in fields {
        if result.insert(name, value).is_some() {
            return None;
        }
    }
    Some(result)
}

fn correct_resource(form: &Params, expected: &str) -> bool {
    // Older connectors may omit the indicator. There is only one possible
    // audience and the database cannot be reopened for a different issuer.
    form.get("resource").is_none_or(|value| value == expected)
}

fn valid_verifier(value: &str) -> bool {
    (43..=128).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._~".contains(&b))
}

async fn authorize_get(
    State(oauth): State<OAuth>,
    headers: HeaderMap,
    query: Result<Query<Fields>, axum::extract::rejection::QueryRejection>,
) -> Response {
    let Ok(Query(fields)) = query else {
        return failure("invalid_request");
    };
    authorize(oauth, fields, &headers, false).await
}

async fn authorize_post(
    State(oauth): State<OAuth>,
    headers: HeaderMap,
    form: Result<Form<Fields>, axum::extract::rejection::FormRejection>,
) -> Response {
    let Ok(Form(fields)) = form else {
        return failure("invalid_request");
    };
    if !browser::same_origin(&oauth, &headers) {
        return failure("invalid_request");
    }
    authorize(oauth, fields, &headers, true).await
}

async fn authorize(oauth: OAuth, fields: Fields, headers: &HeaderMap, submit: bool) -> Response {
    let Some(mut query) = params(fields) else {
        return failure("invalid_request");
    };
    let space = query.remove("space");
    let pasted = query.remove("invitation");
    let use_session = query.remove("use_session");
    let Some(id) = query.get("client_id").cloned() else {
        return failure("invalid_request");
    };
    let Some(redirect) = query.get("redirect_uri").cloned() else {
        return failure("invalid_request");
    };
    let is_cimd = id.starts_with("https://");
    let client = if is_cimd {
        clients::cimd(&oauth, &id).await
    } else {
        match oauth
            .0
            .store
            .connection()
            .and_then(|conn| Store::client(&conn, &id))
        {
            Ok(client) => client,
            Err(_) => return unavailable(),
        }
    };
    let Some(client) = client else {
        return failure("invalid_client");
    };
    let Some(registrar) = ClientRegistrar::new(&id, &client, Some(&redirect)) else {
        return failure("invalid_request");
    };
    let error = if !correct_resource(&query, &oauth.0.resource) {
        Some("invalid_target")
    } else if query.get("scope").is_some_and(|s| s != SCOPE) {
        Some("invalid_scope")
    } else if query.get("code_challenge_method").map(String::as_str) != Some("S256")
        || !query.get("code_challenge").is_some_and(|s| valid_secret(s))
    {
        Some("invalid_request")
    } else {
        None
    };
    if let Some(error) = error {
        let Ok(mut target) = url::Url::parse(&redirect) else {
            return failure("invalid_request");
        };
        target.query_pairs_mut().append_pair("error", error);
        if let Some(state) = query.get("state") {
            target.query_pairs_mut().append_pair("state", state);
        }
        return oxide_response(
            OxResponse {
                status: Status::Redirect,
                location: Some(target),
                ..Default::default()
            },
            &oauth.0.issuer,
        );
    }
    let request = Request {
        query,
        ..Default::default()
    };
    let current = now();
    if submit && let Some(action) = space {
        let Ok(conn) = oauth.0.store.connection() else {
            return unavailable();
        };
        let ledger = Ledger {
            conn: &conn,
            now: current,
            redirect: Some(&redirect),
        };
        let fields = request.query.clone();
        return match authorization(&registrar, ledger, request, None) {
            Ok(response) if response.status == Status::Ok => {
                super::friends::handle(&oauth, headers, &action, &fields)
            }
            Ok(response) => oxide_response(response, &oauth.0.issuer),
            Err(_) => unavailable(),
        };
    }
    if submit {
        let key = if use_session.is_none() {
            browser::invitation_key(&oauth, pasted.as_deref(), headers)
        } else {
            None
        };
        let result = oauth.0.store.write(current, |tx| {
            let person = if let Some(key) = &key {
                Store::invitation_owner(tx, key, current)?
            } else if let Some(expected) = &use_session {
                oauth
                    .web_owner(tx, headers, current)?
                    .filter(|owner| owner == expected)
            } else {
                None
            };
            let Some(person) = person else {
                return Ok(None);
            };
            let ledger = Ledger {
                conn: tx,
                now: current,
                redirect: Some(&redirect),
            };
            let response = authorization(&registrar, ledger, request, Some(person))?;
            let mut web_cookie = None;
            if has_code(&response) {
                if let Some(key) = &key {
                    let (owner, browser_allowed) =
                        Store::consume_invitation(tx, key, current, false)?
                            .ok_or(rusqlite::Error::InvalidQuery)?;
                    if browser_allowed {
                        let token = secret().map_err(|_| rusqlite::Error::InvalidQuery)?;
                        web_cookie = Some(oauth.start_web(tx, headers, &token, &owner, current)?);
                    }
                }
                if is_cimd {
                    Store::register(tx, &id, &client, current, true)?;
                }
            }
            Ok(Some((response, web_cookie)))
        });
        match result {
            Ok(Some((response, web_cookie))) => {
                let used_invitation = key.is_some() && has_code(&response);
                let mut response = oxide_response(response, &oauth.0.issuer);
                if used_invitation {
                    browser::clear_cookie(&oauth, &mut response);
                }
                if let Some(cookie) = web_cookie {
                    response.headers_mut().append(header::SET_COOKIE, cookie);
                }
                response
            }
            Ok(None) if use_session.is_some() => browser::invalid_session(),
            Ok(None) => browser::invalid_invitation(),
            Err(_) => unavailable(),
        }
    } else {
        let Ok(conn) = oauth.0.store.connection() else {
            return unavailable();
        };
        let ledger = Ledger {
            conn: &conn,
            now: current,
            redirect: Some(&redirect),
        };
        let Ok(person) = oauth.web_owner(&conn, headers, current) else {
            return unavailable();
        };
        let page = browser::consent(
            &oauth,
            &client.name,
            &redirect,
            &request.query,
            person.as_deref(),
        );
        match authorization(&registrar, ledger, request, None) {
            Ok(response) if response.status == Status::Ok => page,
            Ok(response) => oxide_response(response, &oauth.0.issuer),
            Err(_) => unavailable(),
        }
    }
}

fn pkce() -> AddonList {
    let mut extensions = AddonList::new();
    extensions.push_code(Pkce::required());
    extensions
}

fn authorization(
    registrar: &ClientRegistrar<'_>,
    ledger: Ledger<'_>,
    request: Request,
    person: Option<String>,
) -> rusqlite::Result<OxResponse> {
    let solicitor = FnSolicitor(move |_: &mut Request, _: Solicitation<'_>| {
        person.as_ref().map_or_else(
            || OwnerConsent::InProgress(OxResponse::default()),
            |id| OwnerConsent::Authorized(id.clone()),
        )
    });
    let endpoint = Generic {
        registrar,
        authorizer: ledger,
        issuer: Vacant,
        solicitor,
        scopes: Vacant,
        response: Vacant,
    };
    let extended = Extended::extend_with(endpoint, pkce());
    AuthorizationFlow::prepare(extended)
        .and_then(|mut flow| flow.execute(request))
        .map_err(|_| rusqlite::Error::InvalidQuery)
}

fn has_code(response: &OxResponse) -> bool {
    response
        .location
        .as_ref()
        .is_some_and(|url| url.query_pairs().any(|(key, _)| key == "code"))
}

async fn token(
    State(oauth): State<OAuth>,
    headers: HeaderMap,
    form: Result<Form<Fields>, axum::extract::rejection::FormRejection>,
) -> Response {
    let Ok(Form(fields)) = form else {
        return failure("invalid_request");
    };
    let Some(mut body) = params(fields) else {
        return failure("invalid_request");
    };
    if !correct_resource(&body, &oauth.0.resource) {
        return failure("invalid_target");
    }
    let refresh = match body.get("grant_type").map(String::as_str) {
        Some("authorization_code") => false,
        Some("refresh_token") => true,
        _ => return failure("unsupported_grant_type"),
    };
    if !refresh
        && (!body.get("code_verifier").is_some_and(|v| valid_verifier(v))
            || !body.contains_key("redirect_uri"))
    {
        return failure("invalid_request");
    }
    let Some(auth) = Authentication::parse(&headers, &mut body) else {
        return failure("invalid_client");
    };
    if auth.id.starts_with("https://") && !oauth.0.cimd.contains(&auth.id) {
        return failure("invalid_client");
    }
    let current = now();
    let result = oauth.0.store.write(current, |tx| {
        let Some(client) = Store::client(tx, &auth.id)? else {
            return Ok(Err("invalid_client"));
        };
        let redirect = if refresh {
            None
        } else {
            body.get("redirect_uri").map(String::as_str)
        };
        let Some(registrar) = ClientRegistrar::new(&auth.id, &client, redirect) else {
            return Ok(Err("invalid_grant"));
        };
        if auth.method != client.method
            || registrar
                .check(&auth.id, auth.secret.as_deref().map(str::as_bytes))
                .is_err()
        {
            return Ok(Err("invalid_client"));
        }
        let ledger = Ledger {
            conn: tx,
            now: current,
            redirect,
        };
        if refresh && let Some(key) = body.get("refresh_token") {
            ledger.end_replayed_family(key, &auth.id)?;
        }
        let auth_header = auth.oxide_header();
        let mut urlbody = body.clone();
        if auth_header.is_some() {
            urlbody.remove("client_id");
        }
        let request = Request {
            auth: auth_header,
            urlbody,
            ..Default::default()
        };
        let endpoint = Generic {
            registrar,
            authorizer: ledger,
            issuer: ledger,
            scopes: Vacant,
            solicitor: Vacant,
            response: Vacant,
        };
        let response = if refresh {
            RefreshFlow::prepare(endpoint).and_then(|mut flow| flow.execute(request))
        } else {
            AccessTokenFlow::prepare(Extended::extend_with(endpoint, pkce()))
                .and_then(|mut flow| flow.execute(request))
        }
        .map_err(|_| rusqlite::Error::InvalidQuery)?;
        Ok(Ok(response))
    });
    match result {
        Ok(Ok(response)) => oxide_response(response, &oauth.0.issuer),
        Ok(Err("invalid_client")) if headers.contains_key(header::AUTHORIZATION) => (
            StatusCode::UNAUTHORIZED,
            [(header::WWW_AUTHENTICATE, "Basic")],
            Json(json!({"error": "invalid_client"})),
        )
            .into_response(),
        Ok(Err(error)) => failure(error),
        Err(_) => unavailable(),
    }
}

fn oxide_response(mut source: OxResponse, issuer: &str) -> Response {
    let status = match source.status {
        Status::Ok => StatusCode::OK,
        Status::Redirect => StatusCode::FOUND,
        Status::BadRequest => StatusCode::BAD_REQUEST,
        Status::Unauthorized => StatusCode::UNAUTHORIZED,
    };
    let mut response = match source.body.take() {
        Some(Body::Text(text)) => (status, text).into_response(),
        Some(Body::Json(body)) => {
            (status, [(header::CONTENT_TYPE, "application/json")], body).into_response()
        }
        None => status.into_response(),
    };
    if let Some(mut target) = source.location {
        target.query_pairs_mut().append_pair("iss", issuer);
        let Ok(location) = HeaderValue::from_str(target.as_str()) else {
            return unavailable();
        };
        response.headers_mut().insert(header::LOCATION, location);
    }
    if let Some(challenge) = source
        .www_authenticate
        .and_then(|s| HeaderValue::from_str(&s).ok())
    {
        response
            .headers_mut()
            .insert(header::WWW_AUTHENTICATE, challenge);
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_duplicate_parameters_and_a_foreign_resource() {
        assert!(
            params(vec![
                ("resource".into(), "mine".into()),
                ("resource".into(), "theirs".into())
            ])
            .is_none()
        );
        assert!(correct_resource(&Params::new(), "mine"));
        assert!(!correct_resource(
            &Params::from([("resource".into(), "theirs".into())]),
            "mine"
        ));
    }

    #[test]
    fn pkce_verifier_syntax() {
        assert!(valid_verifier(&"-_.~x".repeat(12)));
        assert!(!valid_verifier(&"!".repeat(43)));
        assert!(!valid_verifier(&"a".repeat(42)));
        assert!(!valid_verifier(&"a".repeat(129)));
    }
}
