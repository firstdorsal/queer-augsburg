//! The session itself: who is logged in, log out here, log out everywhere; and the account's
//! logins as a list, of which one can be ended by its id.

use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};

use crate::{
    auth::{
        cookie::session_token_hash,
        error::{internal, AuthError},
        http::{clear_cookie, no_session, AuthJson, RequireSession},
        now_ms, Revocation,
    },
    state::AppState,
    types::{AuthErrorCode, SessionResponseBody, SessionRevokeRequestBody, SessionsResponseBody},
};
use uuid::Uuid;

#[utoipa::path(
    get,
    path = "/api/auth/session/",
    responses(
        (status = 200, description = "The live session of the cookie", body = SessionResponseBody),
        (status = 401, description = "no_session; a sent cookie is removed", body = crate::types::AuthErrorBody)
    ),
    tag = "auth"
)]
pub async fn session(
    State(state): State<AppState>,
    headers: HeaderMap,
    RequireSession(user): RequireSession,
) -> Response {
    let (user_id, session) = (user.user_id, user.session);
    // The session as the cookie's lookup found it; only the address is read here.
    match state.db.login_email_of(&user_id).await {
        Ok(Some(email)) => Json(SessionResponseBody {
            user_id,
            email,
            method: session.method,
            second_factor: session.second_factor.map(|(kind, _)| kind),
            created_at: session.created_at,
            expires_at: session.expires_at,
            recent_login_left_ms: session.recent_login_left_ms(now_ms()),
        })
        .into_response(),
        // The user was deleted since the lookup.
        Ok(None) => no_session(&state.auth, &headers),
        Err(e) => internal("session", e).into_response(),
    }
}

/// Ends the session of the cookie and removes the cookie. Also a session that is no login
/// (it proved no second factor, and its account has one): it would be a login again without
/// that factor. 204 also without a session: logging out twice is no error.
#[utoipa::path(
    post,
    path = "/api/auth/logout/",
    responses(
        (status = 204, description = "Logged out; the cookie is removed"),
        (status = 403, description = "origin_rejected", body = crate::types::AuthErrorBody)
    ),
    tag = "auth"
)]
pub async fn logout(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, AuthError> {
    if let Some(token_hash) = session_token_hash(&headers, state.auth.secure_cookie()) {
        let ended = state
            .db
            .revoke_session_of_cookie(&token_hash, now_ms())
            .await
            .map_err(|e| internal("logout", e))?;
        if let Some(session_id) = ended {
            state.auth.revoke(Revocation::Session(session_id));
        }
    }
    Ok(clear_cookie(
        &state.auth,
        StatusCode::NO_CONTENT.into_response(),
    ))
}

/// Ends every session of the user, this one included, and closes their open editors.
#[utoipa::path(
    post,
    path = "/api/auth/logout_all/",
    responses(
        (status = 204, description = "Every session ended; the cookie is removed"),
        (status = 401, description = "no_session", body = crate::types::AuthErrorBody),
        (status = 403, description = "origin_rejected", body = crate::types::AuthErrorBody)
    ),
    tag = "auth"
)]
pub async fn logout_all(
    State(state): State<AppState>,
    RequireSession(user): RequireSession,
) -> Result<Response, AuthError> {
    state
        .db
        .revoke_user_sessions(&user.user_id, now_ms())
        .await
        .map_err(|e| internal("logout_all", e))?;
    state.auth.revoke(Revocation::User(user.user_id));
    Ok(clear_cookie(
        &state.auth,
        StatusCode::NO_CONTENT.into_response(),
    ))
}

/// The caller's logins, each with the device it was made on: the sessions of the account
/// that are logins at this moment, so none that was ended or has expired, and none that
/// proved no second factor while the account has one. Most recent activity first, at most
/// 100; an account with more does not see the ones longest idle, which `logout_all` ends
/// too. Exactly one of them is `current`, the session of this request.
///
/// A session's device is approximate (`SessionDevice` says where). Nothing is pushed when
/// the list changes: a page asks again after it ended a session, after a
/// `session_not_found`, and when it becomes visible again.
#[utoipa::path(
    get,
    path = "/api/auth/sessions/",
    responses(
        (status = 200, description = "The caller's logins", body = SessionsResponseBody),
        (status = 401, description = "no_session; a sent cookie is removed", body = crate::types::AuthErrorBody)
    ),
    tag = "auth"
)]
pub async fn sessions(
    State(state): State<AppState>,
    headers: HeaderMap,
    RequireSession(user): RequireSession,
) -> Response {
    match state
        .db
        .sessions_of(&user.user_id, user.session, now_ms())
        .await
    {
        Ok(Some(sessions)) => Json(SessionsResponseBody { sessions }).into_response(),
        // The session ended since the lookup.
        Ok(None) => no_session(&state.auth, &headers),
        Err(e) => internal("sessions", e).into_response(),
    }
}

/// Ends one of the caller's logins, by its `id` of `GET /api/auth/sessions/`, and closes its
/// open editors. No recent login is needed for it. The session of this request can be ended
/// too: the cookie is removed with it, as `logout` does.
///
/// An id that names none of the caller's logins gets one answer, 404 `session_not_found`,
/// whatever it is instead: unknown, another account's, of a session that has ended, or of
/// one that is no login. Nothing is ended then; a page takes it as "ended already" and asks
/// for the list again.
#[utoipa::path(
    post,
    path = "/api/auth/session_revoke/",
    request_body = SessionRevokeRequestBody,
    responses(
        (status = 204, description = "The session ended; the cookie is removed if it was the session of this request"),
        (status = 400, description = "invalid_request: no JSON body with an `id`, or `id` is no UUID", body = crate::types::AuthErrorBody),
        (status = 401, description = "no_session; a sent cookie is removed", body = crate::types::AuthErrorBody),
        (status = 403, description = "origin_rejected", body = crate::types::AuthErrorBody),
        (status = 404, description = "session_not_found: the id is unknown, another account's, or of a session that has ended or is no login", body = crate::types::AuthErrorBody)
    ),
    tag = "auth"
)]
pub async fn session_revoke(
    State(state): State<AppState>,
    RequireSession(user): RequireSession,
    AuthJson(body): AuthJson<SessionRevokeRequestBody>,
) -> Result<Response, AuthError> {
    let public_id = Uuid::try_parse(&body.id).map_err(|_| AuthErrorCode::InvalidRequest)?;
    let ended = state
        .db
        .revoke_own_session(&user.user_id, public_id, now_ms())
        .await
        .map_err(|e| internal("session_revoke", e))?
        .ok_or(AuthErrorCode::SessionNotFound)?;
    state.auth.revoke(Revocation::Session(ended));
    let response = StatusCode::NO_CONTENT.into_response();
    Ok(if ended == user.session.id {
        clear_cookie(&state.auth, response)
    } else {
        response
    })
}
