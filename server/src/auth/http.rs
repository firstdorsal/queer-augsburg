//! What the login's handlers share: the session of the request ([`RequireSession`]), a JSON
//! body whose rejection is the login's error body ([`AuthJson`]), the rate limit that runs
//! before any of them ([`rate_limit`]), the answers that set or remove the cookie, and what
//! the routes of the second factors ask and start alike ([`has_second_factor`], [`notify`]).
//! Every refusal of a route under `/api/auth/` is `{"code", "message"}`.
//!
//! Generic over the router's state: it only needs the login's context and the database
//! ([`FromRef`]), so this module depends on neither the server's state nor its handlers.

use super::cookie::with_cookie;
use super::cookie::{clearing_cookie, has_session_cookie, session_cookie, session_token_hash};
use super::error::{internal, AuthError};
use super::notices::start_notices;
use super::rate_limit::Limit;
use super::store::NewSession;
use super::{now_ms, Auth, AuthContext, Revocation, SessionUser};
use crate::db::DB;
use crate::types::AuthErrorCode;
use axum::extract::{ConnectInfo, FromRef, FromRequest, FromRequestParts, Request, State};
use axum::http::request::Parts;
use axum::http::HeaderMap;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::de::DeserializeOwned;
use std::net::SocketAddr;
use std::sync::Arc;

/// The session of the request's cookie, if it is a login (SQL `session_is_login`): one
/// lookup, which also slides the session. A cookie value no token can have is no cookie,
/// without a query.
pub async fn session_of(db: &DB, auth: &AuthContext, headers: &HeaderMap) -> anyhow::Result<Auth> {
    let Some(token_hash) = session_token_hash(headers, auth.secure_cookie()) else {
        return Ok(Auth::anonymous());
    };
    Ok(
        match db.session_by_token_hash(&token_hash, now_ms()).await? {
            Some((session, user_id)) => Auth::logged_in(SessionUser { user_id, session }),
            None => Auth::anonymous(),
        },
    )
}

/// A live session and its user, for a route that needs a login. Without one: 401
/// `no_session`, and a cookie the request came with is removed ([`no_session`]). A failed
/// lookup is 500 `internal`.
pub struct RequireSession(pub SessionUser);

impl<S> FromRequestParts<S> for RequireSession
where
    Arc<AuthContext>: FromRef<S>,
    Arc<DB>: FromRef<S>,
    S: Send + Sync,
{
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Response> {
        let auth = Arc::<AuthContext>::from_ref(state);
        let db = Arc::<DB>::from_ref(state);
        let found = session_of(&db, &auth, &parts.headers)
            .await
            .map_err(|e| internal("session lookup", e).into_response())?;
        match found.into_user() {
            Some(user) => Ok(RequireSession(user)),
            None => Err(no_session(&auth, &parts.headers)),
        }
    }
}

/// A JSON body. Anything that is not one of the route (no JSON content type, bad syntax, a
/// missing or mistyped field, too large) is 400 `invalid_request`, never a text answer.
pub struct AuthJson<T>(pub T);

impl<T, S> FromRequest<S> for AuthJson<T>
where
    T: DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = AuthError;

    async fn from_request(request: Request, state: &S) -> Result<Self, AuthError> {
        Json::<T>::from_request(request, state)
            .await
            .map(|Json(value)| AuthJson(value))
            .map_err(|_| AuthErrorCode::InvalidRequest.into())
    }
}

/// The state of the [`rate_limit`] middleware of one route.
#[derive(Clone)]
pub struct Limited {
    pub auth: Arc<AuthContext>,
    pub limit: Limit,
}

/// Counts the request against its route's limit, the client's (and its IPv6 site's) allowance
/// of it, before anything else of the route runs (no body is read, no session looked up): 429
/// `rate_limited` with `Retry-After` once used up.
/// The client is the TCP peer, or the client a trusted proxy names (`client_ip`); the router
/// is served with `into_make_service_with_connect_info`.
pub async fn rate_limit(State(limited): State<Limited>, request: Request, next: Next) -> Response {
    let Some(ConnectInfo(peer)) = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .copied()
    else {
        return internal("rate limit", "the request has no peer address").into_response();
    };
    let client = limited.auth.client_key(peer.ip(), request.headers());
    match limited.auth.limits().check(limited.limit, client) {
        Ok(()) => next.run(request).await,
        Err(retry_after) => AuthError::RateLimited { retry_after }.into_response(),
    }
}

/// The answer of a login: the cookie set, and editor sockets of a session it replaced closed.
pub fn logged_in(
    auth: &AuthContext,
    session: &NewSession,
    body: Response,
) -> Result<Response, AuthError> {
    if let Some(replaced) = session.replaced {
        auth.revoke(Revocation::Session(replaced));
    }
    let cookie = session_cookie(&session.cookie_value, auth.secure_cookie())
        .map_err(|e| internal("session cookie", e))?;
    Ok(with_cookie(body, cookie))
}

/// `response` with the session cookie removed.
pub fn clear_cookie(auth: &AuthContext, response: Response) -> Response {
    with_cookie(response, clearing_cookie(auth.secure_cookie()))
}

/// 401 `no_session`; a cookie the request came with (expired, revoked, garbage) is removed.
pub fn no_session(auth: &AuthContext, headers: &HeaderMap) -> Response {
    let response = AuthError::Code(AuthErrorCode::NoSession).into_response();
    if has_session_cookie(headers, auth.secure_cookie()) {
        clear_cookie(auth, response)
    } else {
        response
    }
}

/// Whether the account has a second factor, which a change of them asks the session's login
/// to have proven (`require_fresh_login`).
pub async fn has_second_factor(db: &DB, user_id: &str, route: &str) -> Result<bool, AuthError> {
    let factors = db
        .second_factors_of(user_id)
        .await
        .map_err(|e| internal(route, e))?;
    Ok(!factors.is_empty())
}

/// The notice mail to the login email, unless the account had one in the last 10 minutes:
/// then the change waits for the next (`auth::notices`), except the account's first second
/// factor and the block of its codes. The change itself is stored already. The notices are
/// claimed before the answer, so the next change of the account sees the claim; the mail goes
/// out in the background, and only a sent one marks them mailed. A failure here is logged and
/// the housekeeping sends them later.
pub async fn notify(db: &Arc<DB>, auth: &AuthContext, user_id: &str, now: i64) {
    if let Err(e) = start_notices(db, auth, user_id, now).await {
        eprintln!("auth: account notice for {user_id} failed: {e:#}");
    }
}
