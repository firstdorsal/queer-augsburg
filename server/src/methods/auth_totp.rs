//! The Authenticator-App: look at one's own, set it up, remove it. One per account; it is a
//! second factor once a code from the app confirmed its setup.

use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};

use crate::{
    auth::{
        error::{internal, AuthError},
        http::{clear_cookie, has_second_factor, no_session, notify, AuthJson, RequireSession},
        now_ms, require_fresh_login,
        store::{DeleteProblem, TotpFinishProblem},
        totp, Revocation,
    },
    state::AppState,
    types::{
        AuthErrorCode, TotpRegisterFinishRequestBody, TotpRegisterStartResponseBody,
        TotpResponseBody,
    },
};

#[utoipa::path(
    get,
    path = "/api/auth/totp/",
    responses(
        (status = 200, description = "The user's Authenticator-App: when a code confirmed it, or null", body = TotpResponseBody),
        (status = 401, description = "no_session", body = crate::types::AuthErrorBody)
    ),
    tag = "auth"
)]
pub async fn totp(State(state): State<AppState>, RequireSession(user): RequireSession) -> Response {
    match state.db.totp_confirmed_at(&user.user_id).await {
        Ok(confirmed_at) => Json(TotpResponseBody { confirmed_at }).into_response(),
        Err(e) => internal("totp", e).into_response(),
    }
}

/// Starts setting up an Authenticator-App for the logged-in user: a new secret, in place of
/// one whose setup waits for its code. The answer is the only one of the server that holds a
/// secret. Like every change of the second factors it needs a full login of the last 15
/// minutes: the link, and the second factor if the account has one (else 403
/// `reauth_required`).
#[utoipa::path(
    post,
    path = "/api/auth/totp_register_start/",
    responses(
        (status = 200, description = "The secret, as text and as the otpauth URL of a QR code; a code of it confirms it within 15 minutes", body = TotpRegisterStartResponseBody),
        (status = 401, description = "no_session, also for a session that proved no second factor though the account has one", body = crate::types::AuthErrorBody),
        (status = 403, description = "reauth_required: the login is older than 15 minutes", body = crate::types::AuthErrorBody),
        (status = 409, description = "totp_exists: the account has a confirmed Authenticator-App", body = crate::types::AuthErrorBody),
        (status = 429, description = "rate_limited", body = crate::types::AuthErrorBody)
    ),
    tag = "auth"
)]
pub async fn totp_register_start(
    State(state): State<AppState>,
    headers: HeaderMap,
    RequireSession(user): RequireSession,
) -> Result<Response, AuthError> {
    const ROUTE: &str = "totp_register_start";
    let (user_id, session) = (user.user_id, user.session);
    let now = now_ms();
    let has_factor = has_second_factor(&state.db, &user_id, ROUTE).await?;
    require_fresh_login(&session, has_factor, now)?;
    let Some(email) = state
        .db
        .login_email_of(&user_id)
        .await
        .map_err(|e| internal(ROUTE, e))?
    else {
        return Ok(no_session(&state.auth, &headers));
    };
    // The login email is the account's name in the app, as it is the passkey's; an account
    // whose address was removed by hand is named by its id.
    let secret = totp::new_secret();
    let otpauth_url = totp::otpauth_url(&secret, email.as_deref().unwrap_or(&user_id))
        .map_err(|e| internal(ROUTE, e))?;
    let stored = state
        .db
        .start_totp_registration(&user_id, &secret, now)
        .await
        .map_err(|e| internal(ROUTE, e))?;
    if !stored {
        return Err(AuthErrorCode::TotpExists.into());
    }
    Ok(Json(TotpRegisterStartResponseBody {
        secret: secret.base32(),
        otpauth_url,
    })
    .into_response())
}

/// Confirms the setup with a code the app shows: the Authenticator-App is a second factor from
/// here on, and the login email is told. The confirming code logs nobody in. This session has
/// proven the app from here on; the account's other sessions that proved no second factor end,
/// and their open editors close: with a second factor, the link alone is no login any more.
/// The session's login must have been a full one of the last 15 minutes when the setup
/// started (else 403 `reauth_required`), so a setup started in time is finished also once the
/// login has turned older.
#[utoipa::path(
    post,
    path = "/api/auth/totp_register_finish/",
    request_body = TotpRegisterFinishRequestBody,
    responses(
        (status = 201, description = "Confirmed", body = TotpResponseBody),
        (status = 400, description = "invalid_request (also a code that is not six digits), or ceremony_invalid: no setup waits for a code (none was started, or it was started 15 minutes or longer ago)", body = crate::types::AuthErrorBody),
        (status = 401, description = "no_session (also when the session ended meanwhile), or second_factor_rejected: the code is not the app's at this time; nothing changed", body = crate::types::AuthErrorBody),
        (status = 403, description = "reauth_required: the login was older than 15 minutes when the setup started", body = crate::types::AuthErrorBody),
        (status = 409, description = "totp_exists: the setup was confirmed already", body = crate::types::AuthErrorBody),
        (status = 429, description = "rate_limited", body = crate::types::AuthErrorBody)
    ),
    tag = "auth"
)]
pub async fn totp_register_finish(
    State(state): State<AppState>,
    headers: HeaderMap,
    RequireSession(user): RequireSession,
    AuthJson(body): AuthJson<TotpRegisterFinishRequestBody>,
) -> Result<Response, AuthError> {
    const ROUTE: &str = "totp_register_finish";
    let (user_id, session) = (user.user_id, user.session);
    let now = now_ms();
    let code = totp::parse_code(&body.code).ok_or(AuthErrorCode::InvalidRequest)?;
    let has_factor = has_second_factor(&state.db, &user_id, ROUTE).await?;
    let fresh_at = |at| require_fresh_login(&session, has_factor, at).is_ok();
    let revoked_sessions = match state
        .db
        .finish_totp_registration(&user_id, session, &code, fresh_at, now)
        .await
        .map_err(|e| internal(ROUTE, e))?
    {
        Ok(revoked_sessions) => revoked_sessions,
        Err(TotpFinishProblem::Exists) => return Err(AuthErrorCode::TotpExists.into()),
        Err(TotpFinishProblem::NotWaiting) => return Err(AuthErrorCode::CeremonyInvalid.into()),
        Err(TotpFinishProblem::LoginTooOld) => return Err(AuthErrorCode::ReauthRequired.into()),
        Err(TotpFinishProblem::WrongCode) => return Err(AuthError::TotpSetupRejected),
        Err(TotpFinishProblem::NoLogin) => return Ok(no_session(&state.auth, &headers)),
    };
    for revoked in revoked_sessions {
        state.auth.revoke(Revocation::Session(revoked));
    }
    notify(&state.db, &state.auth, &user_id, now).await;
    Ok((
        StatusCode::CREATED,
        Json(TotpResponseBody {
            confirmed_at: Some(now),
        }),
    )
        .into_response())
}

/// Removes the user's Authenticator-App, ends the sessions that proved it (this one too, if
/// it did: then the cookie is removed) and those of the account that proved no second factor,
/// and tells the login email about it. Like setting one up, it needs a full login of the last
/// 15 minutes (else 403 `reauth_required`).
#[utoipa::path(
    post,
    path = "/api/auth/totp_delete/",
    responses(
        (status = 204, description = "Removed; the sessions that proved it and the account's sessions that proved no second factor ended, and the cookie is removed if this session was one of them"),
        (status = 401, description = "no_session, also for a session that proved no second factor though the account has one, and when the session ended while the request ran", body = crate::types::AuthErrorBody),
        (status = 403, description = "reauth_required: the login is older than 15 minutes", body = crate::types::AuthErrorBody),
        (status = 404, description = "not_found: the account has no confirmed Authenticator-App", body = crate::types::AuthErrorBody),
        (status = 429, description = "rate_limited", body = crate::types::AuthErrorBody)
    ),
    tag = "auth"
)]
pub async fn totp_delete(
    State(state): State<AppState>,
    headers: HeaderMap,
    RequireSession(user): RequireSession,
) -> Result<Response, AuthError> {
    const ROUTE: &str = "totp_delete";
    let (user_id, session) = (user.user_id, user.session);
    let now = now_ms();
    let has_factor = has_second_factor(&state.db, &user_id, ROUTE).await?;
    require_fresh_login(&session, has_factor, now)?;
    let revoked_sessions = match state
        .db
        .delete_totp(&user_id, session, now)
        .await
        .map_err(|e| internal(ROUTE, e))?
    {
        Ok(revoked_sessions) => revoked_sessions,
        Err(DeleteProblem::NotFound) => return Err(AuthError::TotpNotFound),
        Err(DeleteProblem::NoLogin) => return Ok(no_session(&state.auth, &headers)),
    };
    for revoked in &revoked_sessions {
        state.auth.revoke(Revocation::Session(*revoked));
    }
    notify(&state.db, &state.auth, &user_id, now).await;
    let response = StatusCode::NO_CONTENT.into_response();
    Ok(if revoked_sessions.contains(&session.id) {
        clear_cookie(&state.auth, response)
    } else {
        response
    })
}
