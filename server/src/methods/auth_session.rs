//! The session itself: who is logged in, log out here, log out everywhere.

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
        http::{clear_cookie, no_session, RequireSession},
        now_ms, Revocation,
    },
    state::AppState,
    types::SessionResponseBody,
};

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
