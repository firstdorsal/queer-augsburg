//! Routes of the Interossea login that a web bundle from before the own login still calls,
//! so that it shows "logged out" instead of a broken page. Routed only while the config has
//! `auth.interosseaLegacyRoutes: true`, which the deployment renders for the rollback window
//! only (`router::build`); the cleanup release after the window removes them.

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};

use crate::extractors::AuthExtractor;

/// A number, always: the old client `parseInt`s it and renews every 0.9 × that many seconds;
/// anything that is not a number makes it renew without pause, forever.
#[utoipa::path(
    get,
    path = "/api/get_assertion_validity_seconds/",
    responses(
        (status = 200, description = "Legacy: always 600 (the old client's renew interval)", body = String)
    ),
    tag = "auth"
)]
pub async fn get_assertion_validity_seconds() -> &'static str {
    "600"
}

fn ok_with_session(auth: &crate::auth::Auth) -> Response {
    if auth.session().is_some() {
        (StatusCode::OK, "OK").into_response()
    } else {
        (StatusCode::UNAUTHORIZED, "Unauthorized").into_response()
    }
}

/// The old editor's "renew session": 200 while the request has a live session cookie, so it
/// reports "renewed", 401 otherwise ("logged out"). The `InterosseaUserAssertion` header is
/// not read.
#[utoipa::path(
    post,
    path = "/api/get_session_cookie/",
    responses(
        (status = 200, description = "Legacy: the request has a live session", body = String),
        (status = 401, description = "Legacy: no live session", body = String)
    ),
    tag = "auth"
)]
pub async fn get_session_cookie(AuthExtractor(auth): AuthExtractor) -> Response {
    ok_with_session(&auth)
}

/// The old app called this at every start. The account exists since the login that made the
/// session, so there is nothing to create.
#[utoipa::path(
    post,
    path = "/api/create_own_user/",
    responses(
        (status = 200, description = "Legacy: the request has a live session", body = String),
        (status = 401, description = "Legacy: no live session", body = String)
    ),
    tag = "users"
)]
pub async fn create_own_user(AuthExtractor(auth): AuthExtractor) -> Response {
    ok_with_session(&auth)
}
