//! What the login's handlers share: the session of the request ([`MaybeSession`],
//! [`RequireSession`]), a JSON body whose rejection is the login's error body ([`AuthJson`]),
//! the rate limit that runs before any of them ([`rate_limit`]), the earliest time an answer
//! may leave ([`AnswerFloor`]), and the answers that set or remove the cookie. Every refusal
//! of a route under `/api/auth/` is `{"code", "message"}`.
//!
//! Generic over the router's state: it only needs the login's context and the database
//! ([`FromRef`]), so this module depends on neither the server's state nor its handlers.

use super::cookie::with_cookie;
use super::cookie::{clearing_cookie, has_session_cookie, session_cookie, session_token_hash};
use super::error::{internal, AuthError};
use super::rate_limit::Limit;
use super::store::NewSession;
use super::{now_ms, Auth, AuthContext, Revocation, SessionUser, EMAIL_FIRST_ANSWER_TIME};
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
use std::time::{Duration, Instant};

/// The live session of the request's cookie, if any: one lookup, which also slides the
/// session. A cookie value no token can have is no cookie, without a query.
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

/// The session of the request, live or none, for a route that works either way (a login
/// replaces it, a logout ends it). A failed lookup is 500 `internal`.
pub struct MaybeSession(pub Auth);

impl<S> FromRequestParts<S> for MaybeSession
where
    Arc<AuthContext>: FromRef<S>,
    Arc<DB>: FromRef<S>,
    S: Send + Sync,
{
    type Rejection = AuthError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, AuthError> {
        let auth = Arc::<AuthContext>::from_ref(state);
        let db = Arc::<DB>::from_ref(state);
        session_of(&db, &auth, &parts.headers)
            .await
            .map(MaybeSession)
            .map_err(|e| internal("session lookup", e))
    }
}

/// A live session and its user, for a route that needs a login. Without one: 401
/// `no_session`, and a cookie the request came with is removed ([`no_session`]).
pub struct RequireSession(pub SessionUser);

impl<S> FromRequestParts<S> for RequireSession
where
    Arc<AuthContext>: FromRef<S>,
    Arc<DB>: FromRef<S>,
    S: Send + Sync,
{
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Response> {
        let MaybeSession(found) = MaybeSession::from_request_parts(parts, state)
            .await
            .map_err(IntoResponse::into_response)?;
        match found.into_user() {
            Some(user) => Ok(RequireSession(user)),
            None => Err(no_session(
                &Arc::<AuthContext>::from_ref(state),
                &parts.headers,
            )),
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

/// The earliest time an answer may leave whose duration must not tell what the server found:
/// [`EMAIL_FIRST_ANSWER_TIME`] after the handler took the request. Work that ends before it
/// is not seen in the answer's time; work that ends after it is not held back.
#[derive(Clone, Copy, Debug)]
pub struct AnswerFloor(Instant);

/// How long before the floor the runtime's timer hands the wait over to the clock
/// ([`AnswerFloor::wait`]): more than the timer wakes a task late, which is under two
/// milliseconds unless the runtime is busy.
const FLOOR_TIMER_MARGIN: Duration = Duration::from_millis(3);

impl AnswerFloor {
    /// Counted from now: taken where the handler starts, before its work.
    pub fn from_now() -> Self {
        Self(Instant::now() + EMAIL_FIRST_ANSWER_TIME)
    }

    /// Returns when the clock shows the floor, or at once if it is past.
    ///
    /// The runtime's timer wakes a task not at its deadline but up to two milliseconds after
    /// it, and how long after depends on when the runtime went idle: it sleeps a whole number
    /// of milliseconds counted from that moment, which is the moment the handler's work ended.
    /// A wait on the timer alone would carry the work's duration into the answer's time. So
    /// the timer covers the wait only up to [`FLOOR_TIMER_MARGIN`] before the floor, and the
    /// rest is spent yielding to the runtime until the clock shows the floor, which the end of
    /// the work has no part in.
    pub async fn wait(self) {
        tokio::time::sleep_until((self.0 - FLOOR_TIMER_MARGIN).into()).await;
        while Instant::now() < self.0 {
            tokio::task::yield_now().await;
        }
    }
}

/// Which limit a route counts against ([`rate_limit`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteLimit {
    /// The client's (and its IPv6 site's) allowance of this limit.
    Client(Limit),
    /// A passkey login start: the client's passkey steps and the server's login starts,
    /// counted in both or in neither.
    LoginStart,
}

/// The state of the [`rate_limit`] middleware of one route.
#[derive(Clone)]
pub struct Limited {
    pub auth: Arc<AuthContext>,
    pub limit: RouteLimit,
}

/// Counts the request against its route's limit before anything else of the route runs (no
/// body is read, no session looked up): 429 `rate_limited` with `Retry-After` once used up.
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
    let limits = limited.auth.limits();
    let client = limited.auth.client_key(peer.ip(), request.headers());
    let checked = match limited.limit {
        RouteLimit::Client(limit) => limits.check(limit, client),
        RouteLimit::LoginStart => limits.check_login_start(client),
    };
    match checked {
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
        auth.revoke(Revocation::Session(replaced.id));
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Work shorter than the floor is answered no earlier than the floor; work that ends
    /// after the floor is not held back.
    #[tokio::test]
    async fn an_answer_floor_holds_short_work_and_adds_nothing_to_long_work() {
        let came = Instant::now();
        AnswerFloor::from_now().wait().await;
        assert!(came.elapsed() >= EMAIL_FIRST_ANSWER_TIME);

        let floor = AnswerFloor::from_now();
        std::thread::sleep(EMAIL_FIRST_ANSWER_TIME + Duration::from_millis(1));
        let work_ended = Instant::now();
        floor.wait().await;
        let held = work_ended.elapsed();
        assert!(held < EMAIL_FIRST_ANSWER_TIME, "{held:?}");
    }

    const WORK: Duration = Duration::from_micros(500);

    /// A few answers whose work takes [`WORK`]: how long after its floor each one left.
    async fn late_after_work() -> Vec<Duration> {
        let mut late = Vec::new();
        for _ in 0..5 {
            let floor = AnswerFloor::from_now();
            let began = Instant::now();
            while began.elapsed() < WORK {
                std::hint::spin_loop();
            }
            floor.wait().await;
            late.push(
                Instant::now()
                    .checked_duration_since(floor.0)
                    .expect("not before the floor"),
            );
        }
        late
    }

    /// The answer leaves when the clock shows the floor, whenever the work ended before it.
    /// Here the work takes half a millisecond, and the runtime's timer alone would wake the
    /// handler at least that long after the floor (see [`AnswerFloor::wait`]). One of a few
    /// tries suffices, so that a busy machine, where any wake-up may come late, fails nothing.
    #[tokio::test]
    async fn an_answer_leaves_at_its_floor_whenever_the_work_ended() {
        let late = late_after_work().await;
        assert!(late.iter().any(|late| *late < WORK / 2), "{late:?}");
    }

    /// The same on a worker thread of the runtime the server runs on.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_answer_leaves_at_its_floor_on_a_worker_thread_too() {
        let late = tokio::spawn(late_after_work()).await.unwrap();
        assert!(late.iter().any(|late| *late < WORK / 2), "{late:?}");
    }

    /// The floor is far above the work it hides and far below what a login may take.
    #[test]
    fn the_floor_is_fifty_milliseconds() {
        assert_eq!(EMAIL_FIRST_ANSWER_TIME, Duration::from_millis(50));
    }
}
