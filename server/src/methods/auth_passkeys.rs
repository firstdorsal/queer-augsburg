//! Passkeys: register, list, rename and delete one's own.

use axum::{
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use webauthn_rs::prelude::{CredentialID, PasskeyRegistration, RegisterPublicKeyCredential, Uuid};

use crate::{
    auth::{
        error::{internal, AuthError},
        http::{clear_cookie, no_session, AuthJson, RequireSession},
        ids::{CeremonyId, PasskeyId},
        notices::start_notices,
        now_ms, passkey_name, require_fresh_login,
        store::{DeleteProblem, RegisterProblem},
        webauthn::{registration_options, CREDENTIAL_ID_LENGTHS},
        Revocation, MAX_PASSKEYS,
    },
    state::AppState,
    types::{
        AuthErrorCode, PasskeyDeleteRequestBody, PasskeyRegisterFinishRequestBody,
        PasskeyRegisterStartResponseBody, PasskeyRenameRequestBody, PasskeyResponseBody,
        PasskeysResponseBody,
    },
};

const REJECTED: AuthError = AuthError::Code(AuthErrorCode::PasskeyRejected);

fn state_json(state: &impl serde::Serialize, route: &str) -> Result<serde_json::Value, AuthError> {
    serde_json::to_value(state).map_err(|e| internal(route, e))
}

/// Whether the account has a second factor, which a change of them asks the session's login
/// to have proven ([`require_fresh_login`]).
async fn has_second_factor(
    state: &AppState,
    user_id: &str,
    route: &str,
) -> Result<bool, AuthError> {
    let factors = state
        .db
        .second_factors_of(user_id)
        .await
        .map_err(|e| internal(route, e))?;
    Ok(!factors.is_empty())
}

#[utoipa::path(
    get,
    path = "/api/auth/passkeys/",
    responses(
        (status = 200, description = "The user's passkeys, newest first", body = PasskeysResponseBody),
        (status = 401, description = "no_session", body = crate::types::AuthErrorBody)
    ),
    tag = "auth"
)]
pub async fn passkeys(
    State(state): State<AppState>,
    RequireSession(user): RequireSession,
) -> Response {
    match state.db.passkey_list(&user.user_id).await {
        Ok(passkeys) => Json(PasskeysResponseBody { passkeys }).into_response(),
        Err(e) => internal("passkeys", e).into_response(),
    }
}

/// Starts registering a passkey for the logged-in user. The ceremony belongs to this session,
/// whose login must be a full one of the last 15 minutes: the link, and the second factor if
/// the account has one (else 403 `reauth_required`).
#[utoipa::path(
    post,
    path = "/api/auth/passkey_register_start/",
    responses(
        (status = 200, description = "The ceremony; options is PublicKeyCredentialCreationOptionsJSON", body = PasskeyRegisterStartResponseBody),
        (status = 401, description = "no_session, also for a session that proved no second factor though the account has one", body = crate::types::AuthErrorBody),
        (status = 403, description = "reauth_required: the login is older than 15 minutes", body = crate::types::AuthErrorBody),
        (status = 409, description = "too_many_passkeys", body = crate::types::AuthErrorBody),
        (status = 429, description = "rate_limited", body = crate::types::AuthErrorBody)
    ),
    tag = "auth"
)]
pub async fn passkey_register_start(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    RequireSession(user): RequireSession,
) -> Result<Response, AuthError> {
    const ROUTE: &str = "passkey_register_start";
    let (user_id, session) = (user.user_id, user.session);
    let has_factor = has_second_factor(&state, &user_id, ROUTE).await?;
    require_fresh_login(&session, has_factor, now_ms())?;
    let Some(profile) = state
        .db
        .registration_profile(&user_id, Uuid::new_v4())
        .await
        .map_err(|e| internal(ROUTE, e))?
    else {
        return Ok(no_session(&state.auth, &headers));
    };
    if profile.passkey_count >= MAX_PASSKEYS {
        return Err(AuthErrorCode::TooManyPasskeys.into());
    }
    // The login email is the passkey's name and display name, nothing of the member: the
    // authenticator keeps it, and a provider that syncs passkeys holds it too. An account
    // whose address was removed by hand is named by its id.
    let user_name = profile.email.unwrap_or_else(|| user_id.clone());
    let exclude: Vec<CredentialID> = profile.credential_ids.into_iter().collect();
    let (challenge, ceremony) = state
        .auth
        .webauthn()
        .start_passkey_registration(
            profile.webauthn_user_id,
            &user_name,
            &user_name,
            (!exclude.is_empty()).then_some(exclude),
        )
        .map_err(|e| internal(ROUTE, e))?;
    let ceremony_id = state
        .db
        .store_registration_ceremony(&user_id, session, &state_json(&ceremony, ROUTE)?, now_ms())
        .await
        .map_err(|e| internal(ROUTE, e))?;
    Ok(Json(PasskeyRegisterStartResponseBody {
        ceremony_id: ceremony_id.to_string(),
        options: registration_options(challenge).map_err(|e| internal(ROUTE, e))?,
    })
    .into_response())
}

/// Stores the new passkey under `name` and mails the login email about it. This session has
/// proven the passkey from here on. The account's other sessions that proved no second
/// factor end, and their open editors close: with a second factor, the link alone is no
/// login any more.
#[utoipa::path(
    post,
    path = "/api/auth/passkey_register_finish/",
    request_body = PasskeyRegisterFinishRequestBody,
    responses(
        (status = 201, description = "Registered", body = PasskeyResponseBody),
        (status = 400, description = "invalid_name, invalid_request, or ceremony_invalid (unknown, expired, used or of another session)", body = crate::types::AuthErrorBody),
        (status = 401, description = "no_session (also when the session ended while the passkey was made), or passkey_rejected (also for a credential id too short or too long)", body = crate::types::AuthErrorBody),
        (status = 403, description = "reauth_required: the ceremony started more than 15 minutes after the login", body = crate::types::AuthErrorBody),
        (status = 409, description = "passkey_exists or too_many_passkeys", body = crate::types::AuthErrorBody),
        (status = 429, description = "rate_limited", body = crate::types::AuthErrorBody)
    ),
    tag = "auth"
)]
pub async fn passkey_register_finish(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    RequireSession(user): RequireSession,
    AuthJson(body): AuthJson<PasskeyRegisterFinishRequestBody>,
) -> Result<Response, AuthError> {
    const ROUTE: &str = "passkey_register_finish";
    let (user_id, session) = (user.user_id, user.session);
    // Before the ceremony is taken: a bad name can be corrected and sent again.
    let name = passkey_name(&body.name).ok_or(AuthErrorCode::InvalidName)?;
    let now = now_ms();
    let ceremony_id = CeremonyId::parse(&body.ceremony_id).ok_or(AuthErrorCode::CeremonyInvalid)?;
    let ceremony = state
        .db
        .take_registration_ceremony(&ceremony_id, &user_id, session, now)
        .await
        .map_err(|e| internal(ROUTE, e))?
        .ok_or(AuthErrorCode::CeremonyInvalid)?;
    // The start checked it; again here, for the time the ceremony was made.
    let has_factor = has_second_factor(&state, &user_id, ROUTE).await?;
    require_fresh_login(&session, has_factor, ceremony.created_at)?;
    let ceremony_state: PasskeyRegistration =
        serde_json::from_value(ceremony.state).map_err(|e| internal(ROUTE, e))?;
    let credential: RegisterPublicKeyCredential =
        serde_json::from_value(body.credential).map_err(|_| REJECTED)?;
    let passkey = state
        .auth
        .webauthn()
        .finish_passkey_registration(&credential, &ceremony_state)
        .map_err(|_| REJECTED)?;
    if !CREDENTIAL_ID_LENGTHS.contains(&passkey.cred_id().len()) {
        return Err(REJECTED);
    }
    let registered = match state
        .db
        .register_passkey(&user_id, session, &passkey, &name, now)
        .await
        .map_err(|e| internal(ROUTE, e))?
    {
        Ok(registered) => registered,
        Err(RegisterProblem::TooManyPasskeys) => return Err(AuthErrorCode::TooManyPasskeys.into()),
        Err(RegisterProblem::Exists) => return Err(AuthErrorCode::PasskeyExists.into()),
        Err(RegisterProblem::NoLogin) => return Ok(no_session(&state.auth, &headers)),
    };
    for revoked in &registered.revoked_sessions {
        state.auth.revoke(Revocation::Session(*revoked));
    }
    notify(&state, &user_id, now).await;
    Ok((
        StatusCode::CREATED,
        Json(PasskeyResponseBody {
            passkey: registered.info,
        }),
    )
        .into_response())
}

/// Renames one of the user's passkeys. A passkey step like the others.
#[utoipa::path(
    post,
    path = "/api/auth/passkey_rename/",
    request_body = PasskeyRenameRequestBody,
    responses(
        (status = 200, description = "Renamed", body = PasskeyResponseBody),
        (status = 400, description = "invalid_name or invalid_request", body = crate::types::AuthErrorBody),
        (status = 401, description = "no_session", body = crate::types::AuthErrorBody),
        (status = 404, description = "not_found (also for another user's passkey)", body = crate::types::AuthErrorBody),
        (status = 429, description = "rate_limited", body = crate::types::AuthErrorBody)
    ),
    tag = "auth"
)]
pub async fn passkey_rename(
    State(state): State<AppState>,
    RequireSession(user): RequireSession,
    AuthJson(body): AuthJson<PasskeyRenameRequestBody>,
) -> Result<Response, AuthError> {
    let user_id = user.user_id;
    let name = passkey_name(&body.name).ok_or(AuthErrorCode::InvalidName)?;
    let id = PasskeyId::parse(&body.id).ok_or(AuthErrorCode::NotFound)?;
    let passkey = state
        .db
        .rename_passkey(&user_id, &id, &name)
        .await
        .map_err(|e| internal("passkey_rename", e))?
        .ok_or(AuthErrorCode::NotFound)?;
    Ok(Json(PasskeyResponseBody { passkey }).into_response())
}

/// Deletes one of the user's passkeys, ends the sessions whose logins proved it (this one too,
/// if it did: then the cookie is removed) and those of the account that proved no second
/// factor, and tells the login email about it. Like adding one, it needs a full login of the
/// last 15 minutes (else 403 `reauth_required`): a cookie of any age must not take an
/// account's second factors away. A passkey step like the others.
#[utoipa::path(
    post,
    path = "/api/auth/passkey_delete/",
    request_body = PasskeyDeleteRequestBody,
    responses(
        (status = 204, description = "Deleted; the sessions whose logins proved it and the account's sessions that proved no second factor ended, and the cookie is removed if this session was one of them"),
        (status = 400, description = "invalid_request", body = crate::types::AuthErrorBody),
        (status = 401, description = "no_session, also for a session that proved no second factor though the account has one, and when the session ended while the request ran", body = crate::types::AuthErrorBody),
        (status = 403, description = "reauth_required: the login is older than 15 minutes", body = crate::types::AuthErrorBody),
        (status = 404, description = "not_found (also for another user's passkey)", body = crate::types::AuthErrorBody),
        (status = 429, description = "rate_limited", body = crate::types::AuthErrorBody)
    ),
    tag = "auth"
)]
pub async fn passkey_delete(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    RequireSession(user): RequireSession,
    AuthJson(body): AuthJson<PasskeyDeleteRequestBody>,
) -> Result<Response, AuthError> {
    const ROUTE: &str = "passkey_delete";
    let (user_id, session) = (user.user_id, user.session);
    let now = now_ms();
    let has_factor = has_second_factor(&state, &user_id, ROUTE).await?;
    require_fresh_login(&session, has_factor, now)?;
    let id = PasskeyId::parse(&body.id).ok_or(AuthErrorCode::NotFound)?;
    let deleted = match state
        .db
        .delete_passkey(&user_id, session, &id, now)
        .await
        .map_err(|e| internal(ROUTE, e))?
    {
        Ok(deleted) => deleted,
        Err(DeleteProblem::NotFound) => return Err(AuthErrorCode::NotFound.into()),
        Err(DeleteProblem::NoLogin) => return Ok(no_session(&state.auth, &headers)),
    };
    for revoked in &deleted.revoked_sessions {
        state.auth.revoke(Revocation::Session(*revoked));
    }
    notify(&state, &user_id, now).await;
    let response = StatusCode::NO_CONTENT.into_response();
    Ok(if deleted.revoked_sessions.contains(&session.id) {
        clear_cookie(&state.auth, response)
    } else {
        response
    })
}

/// The notice mail to the login email, unless the account had one in the last 10 minutes:
/// then the change waits for the next (`auth::notices`). The change itself is stored already.
/// The notices are claimed before the answer, so the next change of the account sees the
/// claim; the mail goes out in the background, and only a sent one marks them mailed. A
/// failure here is logged and the housekeeping sends them later.
async fn notify(state: &AppState, user_id: &str, now: i64) {
    if let Err(e) = start_notices(&state.db, &state.auth, user_id, now).await {
        eprintln!("auth: account notice for {user_id} failed: {e:#}");
    }
}
