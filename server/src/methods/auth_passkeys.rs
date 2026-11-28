//! Passkeys: log in with one (discoverable or email first), and register, list, rename and
//! delete one's own. A user-verified passkey login is a complete login.

use axum::{
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use webauthn_rs::prelude::{
    Credential, CredentialID, DiscoverableAuthentication, Passkey, PasskeyAuthentication,
    PasskeyRegistration, PublicKeyCredential, RegisterPublicKeyCredential, Uuid,
};

use crate::{
    auth::{
        email::parse_login_email,
        error::{internal, AuthError},
        http::{
            clear_cookie, logged_in, no_session, AnswerFloor, AuthJson, MaybeSession,
            RequireSession,
        },
        ids::{CeremonyId, PasskeyId},
        notices::start_notices,
        now_ms, passkey_name, require_recent_login,
        store::{CeremonyKind, PasskeyOwner, RegisterProblem, StoredPasskey},
        webauthn::{
            login_options, registration_options, with_allowed_credentials, CREDENTIAL_ID_LENGTHS,
        },
        Auth, Revocation, MAX_PASSKEYS,
    },
    state::AppState,
    types::{
        AuthErrorCode, PasskeyDeleteRequestBody, PasskeyLoginFinishRequestBody,
        PasskeyLoginStartRequestBody, PasskeyLoginStartResponseBody,
        PasskeyRegisterFinishRequestBody, PasskeyRegisterStartResponseBody,
        PasskeyRenameRequestBody, PasskeyResponseBody, PasskeysResponseBody,
    },
};

const REJECTED: AuthError = AuthError::Code(AuthErrorCode::PasskeyRejected);

fn state_json(state: &impl serde::Serialize, route: &str) -> Result<serde_json::Value, AuthError> {
    serde_json::to_value(state).map_err(|e| internal(route, e))
}

/// Starts a login. Without an address the browser offers the passkeys it has for this site;
/// with one, the address's passkeys are named (so security keys, which keep no list, work
/// too). An address without an account or without passkeys gets decoy credential ids
/// (`webauthn::decoy_credential_ids`): the answer has the same shape and status for every
/// address, and leaves no earlier than `EMAIL_FIRST_ANSWER_TIME` after the request came, so
/// the work an account's passkeys take does not show in its time ([`AnswerFloor`]).
#[utoipa::path(
    post,
    path = "/api/auth/passkey_login_start/",
    request_body = PasskeyLoginStartRequestBody,
    responses(
        (status = 200, description = "The ceremony; options is PublicKeyCredentialRequestOptionsJSON", body = PasskeyLoginStartResponseBody),
        (status = 400, description = "invalid_email or invalid_request", body = crate::types::AuthErrorBody),
        (status = 429, description = "rate_limited", body = crate::types::AuthErrorBody)
    ),
    tag = "auth"
)]
pub async fn passkey_login_start(
    State(state): State<AppState>,
    AuthJson(body): AuthJson<PasskeyLoginStartRequestBody>,
) -> Result<Json<PasskeyLoginStartResponseBody>, AuthError> {
    const ROUTE: &str = "passkey_login_start";
    let floor = AnswerFloor::from_now();
    let webauthn = state.auth.webauthn();
    let now = now_ms();
    let Some(raw_email) = body.email else {
        let (challenge, ceremony) = webauthn
            .start_discoverable_authentication()
            .map_err(|e| internal(ROUTE, e))?;
        let ceremony_id = state
            .db
            .store_ceremony(
                CeremonyKind::DiscoverableAuthentication,
                None,
                None,
                &state_json(&ceremony, ROUTE)?,
                now,
            )
            .await
            .map_err(|e| internal(ROUTE, e))?;
        return Ok(Json(PasskeyLoginStartResponseBody {
            ceremony_id: ceremony_id.to_string(),
            options: login_options(challenge).map_err(|e| internal(ROUTE, e))?,
        }));
    };
    let email = parse_login_email(&raw_email).ok_or(AuthErrorCode::InvalidEmail)?;
    let answer = email_first_start(&state, &email, now).await;
    floor.wait().await;
    answer
}

/// The ceremony of an email-first login for `email` (already parsed by `parse_login_email`).
async fn email_first_start(
    state: &AppState,
    email: &str,
    now: i64,
) -> Result<Json<PasskeyLoginStartResponseBody>, AuthError> {
    const ROUTE: &str = "passkey_login_start";
    let webauthn = state.auth.webauthn();
    let target = state
        .db
        .passkeys_of_email(email)
        .await
        .map_err(|e| internal(ROUTE, e))?;
    // Only an account with passkeys is named in the ceremony: an address without an account
    // and an account without passkeys are stored alike and fail alike.
    let (user_id, passkeys) = match target.account {
        Some((user_id, passkeys)) if !passkeys.is_empty() => (Some(user_id), passkeys),
        Some(_) | None => (None, Vec::new()),
    };
    let (challenge, ceremony) = webauthn
        .start_passkey_authentication(&passkeys)
        .map_err(|e| internal(ROUTE, e))?;
    let allowed: Vec<Vec<u8>> = if passkeys.is_empty() {
        state.auth.decoy_credential_ids(&target.folded_email)
    } else {
        passkeys
            .iter()
            .map(|passkey| passkey.cred_id().to_vec())
            .collect()
    };
    let ceremony_id = state
        .db
        .store_ceremony(
            CeremonyKind::Authentication,
            user_id.as_deref(),
            None,
            &state_json(&ceremony, ROUTE)?,
            now,
        )
        .await
        .map_err(|e| internal(ROUTE, e))?;
    let options = login_options(challenge).map_err(|e| internal(ROUTE, e))?;
    Ok(Json(PasskeyLoginStartResponseBody {
        ceremony_id: ceremony_id.to_string(),
        options: with_allowed_credentials(options, &allowed),
    }))
}

/// Finishes a login. Every way to fail (unknown, decoy or another user's credential, a bad
/// signature, no user verification, a counter that went back) is the one answer
/// `passkey_rejected`, and every refusal leaves no earlier than `EMAIL_FIRST_ANSWER_TIME`
/// after the request came ([`AnswerFloor`]): a decoy's finish locks no passkey and checks no
/// signature, and that must not show in its time.
#[utoipa::path(
    post,
    path = "/api/auth/passkey_login_finish/",
    request_body = PasskeyLoginFinishRequestBody,
    responses(
        (status = 200, description = "Logged in; sets the cookie __Host-qa_session", body = Object),
        (status = 400, description = "ceremony_invalid (unknown, expired or used), or invalid_request", body = crate::types::AuthErrorBody),
        (status = 401, description = "passkey_rejected", body = crate::types::AuthErrorBody),
        (status = 429, description = "rate_limited", body = crate::types::AuthErrorBody)
    ),
    tag = "auth"
)]
pub async fn passkey_login_finish(
    State(state): State<AppState>,
    MaybeSession(auth): MaybeSession,
    AuthJson(body): AuthJson<PasskeyLoginFinishRequestBody>,
) -> Result<Response, AuthError> {
    let floor = AnswerFloor::from_now();
    let answer = finish_login(&state, auth, body).await;
    if answer.is_err() {
        floor.wait().await;
    }
    answer
}

/// The login of [`passkey_login_finish`], or why it is refused.
async fn finish_login(
    state: &AppState,
    auth: Auth,
    body: PasskeyLoginFinishRequestBody,
) -> Result<Response, AuthError> {
    const ROUTE: &str = "passkey_login_finish";
    let now = now_ms();
    let ceremony_id = CeremonyId::parse(&body.ceremony_id).ok_or(AuthErrorCode::CeremonyInvalid)?;
    let ceremony = state
        .db
        .take_ceremony(&ceremony_id, None, now)
        .await
        .map_err(|e| internal(ROUTE, e))?
        .ok_or(AuthErrorCode::CeremonyInvalid)?;
    let credential: PublicKeyCredential =
        serde_json::from_value(body.credential).map_err(|_| REJECTED)?;
    let webauthn = state.auth.webauthn();
    // A credential id is unique per user only: every lookup names the user it expects, so a
    // copy of another user's credential id (any id can be registered with attestation "none")
    // never finds the other user's passkey.
    let session = match ceremony.kind {
        CeremonyKind::DiscoverableAuthentication => {
            let ceremony_state: DiscoverableAuthentication =
                serde_json::from_value(ceremony.state).map_err(|e| internal(ROUTE, e))?;
            let (handle, credential_id) = webauthn
                .identify_discoverable_authentication(&credential)
                .map_err(|_| REJECTED)?;
            let credential_id = credential_id.to_vec();
            let verify = |stored: StoredPasskey| {
                // The lookup found the handle's passkey; checked again here.
                if stored.webauthn_user_id != Some(handle) {
                    return None;
                }
                let result = webauthn
                    .finish_discoverable_authentication_v2(
                        &credential,
                        ceremony_state,
                        &stored.passkey,
                    )
                    .ok()?;
                updated(stored.passkey, &result)
            };
            state
                .db
                .login_with_passkey(
                    PasskeyOwner::Handle(handle),
                    &credential_id,
                    auth.session(),
                    now,
                    verify,
                )
                .await
        }
        CeremonyKind::Authentication => {
            let credential_id = credential.get_credential_id().to_vec();
            // A decoy ceremony (no account, or no passkeys) looks the credential up all the
            // same. It finds nothing, so it locks no row and checks no signature, which an
            // account's finish does: the answer floor of the handler hides that.
            let Some(expected_user) = ceremony.user_id else {
                state
                    .db
                    .login_with_passkey(
                        PasskeyOwner::Nobody,
                        &credential_id,
                        auth.session(),
                        now,
                        |_| None,
                    )
                    .await
                    .map_err(|e| internal(ROUTE, e))?;
                return Err(REJECTED);
            };
            let ceremony_state: PasskeyAuthentication =
                serde_json::from_value(ceremony.state).map_err(|e| internal(ROUTE, e))?;
            let verify = |stored: StoredPasskey| {
                // The lookup found the account's passkey; checked again here.
                if stored.user_id != expected_user {
                    return None;
                }
                // A user handle, if the authenticator sends one, must be the owner's too.
                if let Some(handle) = credential.get_user_unique_id() {
                    if Some(handle)
                        != stored
                            .webauthn_user_id
                            .as_ref()
                            .map(|uuid| &uuid.as_bytes()[..])
                    {
                        return None;
                    }
                }
                // Checks the credential against the ceremony's list and the signature. The
                // counter it checks is the copy taken at the start; `updated` checks it again
                // against the row locked now.
                let result = webauthn
                    .finish_passkey_authentication(&credential, &ceremony_state)
                    .ok()?;
                updated(stored.passkey, &result)
            };
            state
                .db
                .login_with_passkey(
                    PasskeyOwner::User(&expected_user),
                    &credential_id,
                    auth.session(),
                    now,
                    verify,
                )
                .await
        }
        CeremonyKind::Registration => return Err(AuthErrorCode::CeremonyInvalid.into()),
    }
    .map_err(|e| internal(ROUTE, e))?
    .ok_or(REJECTED)?;
    logged_in(
        &state.auth,
        &session,
        Json(serde_json::json!({})).into_response(),
    )
}

/// The stored passkey after a successful assertion, if the assertion was user-verified, is
/// for it, and its signature counter grew past the stored one. `passkey` is the row locked by
/// `login_with_passkey`: an email-first ceremony verified against the copy taken at its start,
/// and a login that finished in between may have moved the counter on since.
fn updated(
    passkey: Passkey,
    result: &webauthn_rs::prelude::AuthenticationResult,
) -> Option<Passkey> {
    let credential = Credential::from(passkey);
    if !result.user_verified() || counter_went_back(credential.counter, result.counter()) {
        return None;
    }
    let mut passkey = Passkey::from(credential);
    passkey.update_credential(result)?;
    Some(passkey)
}

/// WebAuthn's rule (§7.2 step 21, as webauthn-rs applies it to the credential it is given): an
/// authenticator that counts must count up, else it may be a clone. Synced passkeys send 0.
fn counter_went_back(stored: u32, asserted: u32) -> bool {
    (asserted > 0 || stored > 0) && asserted <= stored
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
/// whose login must be at most 15 minutes old (else 403 `reauth_required`).
#[utoipa::path(
    post,
    path = "/api/auth/passkey_register_start/",
    responses(
        (status = 200, description = "The ceremony; options is PublicKeyCredentialCreationOptionsJSON", body = PasskeyRegisterStartResponseBody),
        (status = 401, description = "no_session", body = crate::types::AuthErrorBody),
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
    require_recent_login(&session, now_ms())?;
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
        .store_ceremony(
            CeremonyKind::Registration,
            Some(&user_id),
            Some(session),
            &state_json(&ceremony, ROUTE)?,
            now_ms(),
        )
        .await
        .map_err(|e| internal(ROUTE, e))?;
    Ok(Json(PasskeyRegisterStartResponseBody {
        ceremony_id: ceremony_id.to_string(),
        options: registration_options(challenge).map_err(|e| internal(ROUTE, e))?,
    })
    .into_response())
}

/// Stores the new passkey under `name` and mails the login email about it.
#[utoipa::path(
    post,
    path = "/api/auth/passkey_register_finish/",
    request_body = PasskeyRegisterFinishRequestBody,
    responses(
        (status = 201, description = "Registered", body = PasskeyResponseBody),
        (status = 400, description = "invalid_name, invalid_request, or ceremony_invalid (unknown, expired, used or of another session)", body = crate::types::AuthErrorBody),
        (status = 401, description = "no_session, or passkey_rejected (also for a credential id too short or too long)", body = crate::types::AuthErrorBody),
        (status = 403, description = "reauth_required: the ceremony started more than 15 minutes after the login", body = crate::types::AuthErrorBody),
        (status = 409, description = "passkey_exists or too_many_passkeys", body = crate::types::AuthErrorBody),
        (status = 429, description = "rate_limited", body = crate::types::AuthErrorBody)
    ),
    tag = "auth"
)]
pub async fn passkey_register_finish(
    State(state): State<AppState>,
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
        .take_ceremony(&ceremony_id, Some(session), now)
        .await
        .map_err(|e| internal(ROUTE, e))?
        .filter(|ceremony| {
            ceremony.kind == CeremonyKind::Registration
                && ceremony.user_id.as_deref() == Some(&user_id)
        })
        .ok_or(AuthErrorCode::CeremonyInvalid)?;
    // The start checked it; again here, for the time the ceremony was made.
    require_recent_login(&session, ceremony.created_at)?;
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
    let info = match state
        .db
        .register_passkey(&user_id, &passkey, &name, now)
        .await
        .map_err(|e| internal(ROUTE, e))?
    {
        Ok(info) => info,
        Err(RegisterProblem::TooManyPasskeys) => return Err(AuthErrorCode::TooManyPasskeys.into()),
        Err(RegisterProblem::Exists) => return Err(AuthErrorCode::PasskeyExists.into()),
    };
    notify(&state, &user_id, now).await;
    Ok((
        StatusCode::CREATED,
        Json(PasskeyResponseBody { passkey: info }),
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

/// Deletes one of the user's passkeys, ends the sessions its logins made (this one too, if it
/// was made with it: then the cookie is removed) and tells the login email about it. A passkey
/// step like the others.
#[utoipa::path(
    post,
    path = "/api/auth/passkey_delete/",
    request_body = PasskeyDeleteRequestBody,
    responses(
        (status = 204, description = "Deleted; the sessions of its logins ended, and the cookie is removed if this session was one of them"),
        (status = 400, description = "invalid_request", body = crate::types::AuthErrorBody),
        (status = 401, description = "no_session", body = crate::types::AuthErrorBody),
        (status = 404, description = "not_found (also for another user's passkey)", body = crate::types::AuthErrorBody),
        (status = 429, description = "rate_limited", body = crate::types::AuthErrorBody)
    ),
    tag = "auth"
)]
pub async fn passkey_delete(
    State(state): State<AppState>,
    RequireSession(user): RequireSession,
    AuthJson(body): AuthJson<PasskeyDeleteRequestBody>,
) -> Result<Response, AuthError> {
    let (user_id, session) = (user.user_id, user.session);
    let id = PasskeyId::parse(&body.id).ok_or(AuthErrorCode::NotFound)?;
    let now = now_ms();
    let deleted = state
        .db
        .delete_passkey(&user_id, &id, now)
        .await
        .map_err(|e| internal("passkey_delete", e))?
        .ok_or(AuthErrorCode::NotFound)?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_counter_must_grow_unless_the_authenticator_does_not_count() {
        // Synced passkeys (iCloud, Google) send 0 and never count.
        assert!(!counter_went_back(0, 0));
        assert!(!counter_went_back(0, 1));
        assert!(!counter_went_back(5, 6));
        assert!(counter_went_back(5, 5));
        assert!(counter_went_back(5, 2));
        // A counting authenticator that suddenly sends 0: a clone without its state.
        assert!(counter_went_back(5, 0));
    }
}
