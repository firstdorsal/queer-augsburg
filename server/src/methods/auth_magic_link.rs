//! The link mailed to the login email: request it, look at it, start the passkey step of an
//! account that has passkeys, use it.

use axum::{
    extract::{ConnectInfo, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use std::net::SocketAddr;

use crate::{
    auth::{
        cookie::session_token_hash,
        device::device_from_headers,
        email::parse_login_email,
        error::{internal, AuthError},
        http::{logged_in, notify, AuthJson},
        ids::CeremonyId,
        mail::magic_link_mail,
        now_ms,
        rate_limit::MailTo,
        redirect::{valid_redirect, DEFAULT_REDIRECT},
        store::{GivenSecondFactor, LinkProblem, LoginRefusal, SecondFactorStartProblem},
        tokens::{new_token, parse_token},
        totp,
        webauthn::login_options,
    },
    state::AppState,
    types::{
        AuthErrorCode, MagicLinkInspectResponseBody, MagicLinkRequestBody, MagicLinkTokenBody,
        MagicLinkVerifyRequestBody, MagicLinkVerifyResponseBody,
        PasskeySecondFactorStartResponseBody, SecondFactorBody,
    },
};

fn link_problem(problem: LinkProblem) -> AuthError {
    AuthError::Code(match problem {
        LinkProblem::Invalid => AuthErrorCode::LinkInvalid,
        LinkProblem::Expired => AuthErrorCode::LinkExpired,
        LinkProblem::Used => AuthErrorCode::LinkUsed,
        LinkProblem::Void => AuthErrorCode::LinkVoid,
        LinkProblem::AccountNeedsBoard => AuthErrorCode::AccountNeedsBoard,
    })
}

fn login_refusal(refusal: LoginRefusal) -> AuthError {
    match refusal {
        LoginRefusal::Link(problem) => link_problem(problem),
        LoginRefusal::SecondFactorRequired => AuthErrorCode::SecondFactorRequired.into(),
        LoginRefusal::CeremonyInvalid => AuthErrorCode::CeremonyInvalid.into(),
        // The answer says what the wrong second factor did besides being counted: the page
        // of a link it voided must offer a new link, and a block of the codes is named.
        LoginRefusal::SecondFactorRejected {
            link_voided,
            blocked_account,
        } => match (link_voided, blocked_account.is_some()) {
            (link_void, true) => AuthError::TotpBlocked { link_void },
            (true, false) => AuthErrorCode::LinkVoid.into(),
            (false, false) => AuthErrorCode::SecondFactorRejected.into(),
        },
        LoginRefusal::TotpBlocked => AuthError::TotpBlocked { link_void: false },
    }
}

/// Mails a login link to the address, valid 10 minutes, for one use. Always 202 for a valid
/// request, whether the address has an account and whether a mail went out (per address and
/// client at most one a minute and five an hour, per address twenty an hour, and for an
/// address without an account within the server's mail budget), so the answer tells nobody
/// which addresses exist.
#[utoipa::path(
    post,
    path = "/api/auth/magic_link_request/",
    request_body = MagicLinkRequestBody,
    responses(
        (status = 202, description = "Accepted; a mail goes out unless the address had one too recently", body = Object),
        (status = 400, description = "invalid_email, invalid_redirect or invalid_request", body = crate::types::AuthErrorBody),
        (status = 403, description = "origin_rejected", body = crate::types::AuthErrorBody),
        (status = 429, description = "rate_limited, with Retry-After", body = crate::types::AuthErrorBody)
    ),
    tag = "auth"
)]
pub async fn magic_link_request(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    AuthJson(body): AuthJson<MagicLinkRequestBody>,
) -> Result<Response, AuthError> {
    let email = parse_login_email(&body.email).ok_or(AuthErrorCode::InvalidEmail)?;
    let redirect_to = match body.redirect_to {
        None => DEFAULT_REDIRECT.to_string(),
        Some(path) if valid_redirect(&path) => path,
        Some(_) => return Err(AuthErrorCode::InvalidRedirect.into()),
    };
    let token = new_token();
    let requester = state
        .auth
        .requester(state.auth.client_key(peer.ip(), &headers));
    let stored = state
        .db
        .store_magic_link(&email, &redirect_to, &token.hash, &requester, now_ms())
        .await
        .map_err(|e| internal("magic_link_request", e))?;
    if let Some(target) = stored {
        let mail = magic_link_mail(&target.email, state.auth.verify_page(), &token.value);
        // Every link takes from the server's mail budget alike, so the budget ends up the same
        // whether the address has an account or not; only a link to an address without an
        // account can be held back by it. Its row stays all the same, so every request leaves
        // the same row whether the address has an account or not, and the cooldown and the
        // caps then answer the next request alike (a deleted row would let the next request
        // store a new one, a commit that takes longer than the cooldown's rollback for an
        // account, which would tell which addresses have one). Nobody has the token of a
        // held-back link; it expires unused.
        let to = if target.account_exists {
            MailTo::Account
        } else {
            MailTo::NoAccount
        };
        state.auth.send_mail(mail, to, "login");
    }
    Ok((StatusCode::ACCEPTED, Json(serde_json::json!({}))).into_response())
}

/// Who a link is for and which second factors its account has, without using it: the page
/// asks "Als … anmelden?" before [`magic_link_verify`], so a link opened by a mail scanner or
/// sent to someone else logs nobody in by itself, and asks for the second factor of an
/// account that has one.
#[utoipa::path(
    post,
    path = "/api/auth/magic_link_inspect/",
    request_body = MagicLinkTokenBody,
    responses(
        (status = 200, description = "The address of the link and the second factors of its account", body = MagicLinkInspectResponseBody),
        (status = 400, description = "invalid_request", body = crate::types::AuthErrorBody),
        (status = 409, description = "account_needs_board: a member without login email has this contact address", body = crate::types::AuthErrorBody),
        (status = 410, description = "link_invalid, link_expired, link_used or link_void", body = crate::types::AuthErrorBody),
        (status = 429, description = "rate_limited", body = crate::types::AuthErrorBody)
    ),
    tag = "auth"
)]
pub async fn magic_link_inspect(
    State(state): State<AppState>,
    AuthJson(body): AuthJson<MagicLinkTokenBody>,
) -> Result<Json<MagicLinkInspectResponseBody>, AuthError> {
    let hash = parse_token(&body.token).ok_or(AuthErrorCode::LinkInvalid)?;
    let link = state
        .db
        .inspect_magic_link(&hash, now_ms())
        .await
        .map_err(|e| internal("magic_link_inspect", e))?
        .map_err(link_problem)?;
    Ok(Json(MagicLinkInspectResponseBody {
        email: link.email,
        account_exists: link.account_exists,
        second_factors: link.second_factors,
    }))
}

/// Starts the passkey step of a link whose account has passkeys: a ceremony bound to the
/// link, in place of an earlier one of it, and the options the browser asks one of the
/// account's passkeys with. The answer goes to [`magic_link_verify`] with the link. A link
/// that cannot be used answers as [`magic_link_inspect`] does.
#[utoipa::path(
    post,
    path = "/api/auth/passkey_second_factor_start/",
    request_body = MagicLinkTokenBody,
    responses(
        (status = 200, description = "The ceremony; options is PublicKeyCredentialRequestOptionsJSON", body = PasskeySecondFactorStartResponseBody),
        (status = 400, description = "invalid_request, also for a link whose account has no passkey", body = crate::types::AuthErrorBody),
        (status = 409, description = "account_needs_board", body = crate::types::AuthErrorBody),
        (status = 410, description = "link_invalid, link_expired, link_used or link_void", body = crate::types::AuthErrorBody),
        (status = 429, description = "rate_limited", body = crate::types::AuthErrorBody)
    ),
    tag = "auth"
)]
pub async fn passkey_second_factor_start(
    State(state): State<AppState>,
    AuthJson(body): AuthJson<MagicLinkTokenBody>,
) -> Result<Json<PasskeySecondFactorStartResponseBody>, AuthError> {
    const ROUTE: &str = "passkey_second_factor_start";
    let hash = parse_token(&body.token).ok_or(AuthErrorCode::LinkInvalid)?;
    let (ceremony_id, challenge) = state
        .db
        .start_second_factor_ceremony(state.auth.webauthn(), &hash, now_ms())
        .await
        .map_err(|e| internal(ROUTE, e))?
        .map_err(|problem| match problem {
            SecondFactorStartProblem::Link(problem) => link_problem(problem),
            SecondFactorStartProblem::NoPasskeys => AuthErrorCode::InvalidRequest.into(),
        })?;
    Ok(Json(PasskeySecondFactorStartResponseBody {
        ceremony_id: ceremony_id.to_string(),
        options: login_options(challenge).map_err(|e| internal(ROUTE, e))?,
    }))
}

/// Uses the link: the account of its address (created if there is none) is logged in, the
/// session of a cookie the request came with ends. Exactly one of concurrent uses succeeds.
/// The new session keeps the browser, the system and the kind of device the request's
/// `User-Agent` header names (`GET /api/auth/sessions/` shows them), not the header.
///
/// An account that has a second factor is logged in only with `second_factor`: a code of its
/// Authenticator-App, or a passkey's answer to the ceremony of
/// [`passkey_second_factor_start`]. Without it the link stays as it is (401
/// `second_factor_required`). A wrong one is counted (401 `second_factor_rejected`); the one
/// that is the link's last (`SECOND_FACTOR_FAILURES_PER_LINK`) voids the link and is answered
/// as every later use of it is (410 `link_void`). A wrong code is also counted on the
/// account's Authenticator-App: the one that blocks its codes says so in its message, as
/// every code given during the block does, and the login email is told at once. An account
/// without a second factor is logged in by the link alone, whatever else the request gives.
#[utoipa::path(
    post,
    path = "/api/auth/magic_link_verify/",
    request_body = MagicLinkVerifyRequestBody,
    responses(
        (status = 200, description = "Logged in; sets the cookie __Host-qa_session", body = MagicLinkVerifyResponseBody),
        (status = 400, description = "invalid_request (also a second factor that is neither six digits nor a passkey's answer), or ceremony_invalid (the passkey step's ceremony is unknown, expired or of another link: start a new one)", body = crate::types::AuthErrorBody),
        (status = 401, description = "second_factor_required: the account has a second factor and none was given; second_factor_rejected: the one given was not accepted, or the account's codes are blocked after too many wrong ones (the message says so)", body = crate::types::AuthErrorBody),
        (status = 409, description = "account_needs_board: a member without login email has this contact address; the link stays unused", body = crate::types::AuthErrorBody),
        (status = 410, description = "link_invalid, link_expired, link_used or link_void; link_void also for the wrong second factor that voided the link (with the message of the block if it also blocked the account's codes)", body = crate::types::AuthErrorBody),
        (status = 429, description = "rate_limited", body = crate::types::AuthErrorBody)
    ),
    tag = "auth"
)]
pub async fn magic_link_verify(
    State(state): State<AppState>,
    headers: HeaderMap,
    AuthJson(body): AuthJson<MagicLinkVerifyRequestBody>,
) -> Result<Response, AuthError> {
    let hash = parse_token(&body.token).ok_or(AuthErrorCode::LinkInvalid)?;
    // What is no code and no passkey's answer is refused here, before the link is looked at,
    // and counts against nothing.
    let given = match body.second_factor {
        None => None,
        Some(SecondFactorBody::Totp(code)) => Some(GivenSecondFactor::Totp(
            totp::parse_code(&code).ok_or(AuthErrorCode::InvalidRequest)?,
        )),
        Some(SecondFactorBody::Passkey(answer)) => {
            let credential = serde_json::from_value(answer.credential)
                .map_err(|_| AuthErrorCode::InvalidRequest)?;
            // An id no ceremony has is the id of an unknown ceremony.
            let ceremony_id =
                CeremonyId::parse(&answer.ceremony_id).ok_or(AuthErrorCode::CeremonyInvalid)?;
            Some(GivenSecondFactor::Passkey {
                ceremony_id,
                credential: Box::new(credential),
            })
        }
    };
    // The session of the request's cookie ends with a login, by the cookie itself: also one
    // that is no login, which the request's session lookup would not find.
    let replaced = session_token_hash(&headers, state.auth.secure_cookie());
    let device = device_from_headers(&headers);
    let now = now_ms();
    let login = match state
        .db
        .login_with_magic_link(
            state.auth.webauthn(),
            &hash,
            given.as_ref(),
            device,
            replaced.as_ref(),
            now,
        )
        .await
        .map_err(|e| internal("magic_link_verify", e))?
    {
        Ok(login) => login,
        Err(refusal) => {
            // The wrong code that blocked the account's codes wrote the block's notice, which
            // no interval holds back: it goes out with this answer.
            if let LoginRefusal::SecondFactorRejected {
                blocked_account: Some(user_id),
                ..
            } = &refusal
            {
                notify(&state.db, &state.auth, user_id, now).await;
            }
            return Err(login_refusal(refusal));
        }
    };
    let body = Json(MagicLinkVerifyResponseBody {
        redirect_to: login.redirect_to,
        created: login.session.created,
    });
    logged_in(&state.auth, &login.session, body.into_response())
}
