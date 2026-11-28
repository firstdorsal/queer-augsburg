//! The link mailed to the login email: request it, look at it, use it.

use axum::{
    extract::{ConnectInfo, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use std::net::SocketAddr;

use crate::{
    auth::{
        email::parse_login_email,
        error::{internal, AuthError},
        http::{logged_in, AuthJson, MaybeSession},
        mail::magic_link_mail,
        now_ms,
        rate_limit::MailTo,
        redirect::{valid_redirect, DEFAULT_REDIRECT},
        store::LinkProblem,
        tokens::{new_token, parse_token},
    },
    state::AppState,
    types::{
        AuthErrorCode, MagicLinkInspectResponseBody, MagicLinkRequestBody, MagicLinkTokenBody,
        MagicLinkVerifyResponseBody,
    },
};

fn link_problem(problem: LinkProblem) -> AuthError {
    AuthError::Code(match problem {
        LinkProblem::Invalid => AuthErrorCode::LinkInvalid,
        LinkProblem::Expired => AuthErrorCode::LinkExpired,
        LinkProblem::Used => AuthErrorCode::LinkUsed,
        LinkProblem::AccountNeedsBoard => AuthErrorCode::AccountNeedsBoard,
    })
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

/// Who a link is for, without using it: the page asks "Als … anmelden?" before
/// [`magic_link_verify`], so a link opened by a mail scanner or sent to someone else logs
/// nobody in by itself.
#[utoipa::path(
    post,
    path = "/api/auth/magic_link_inspect/",
    request_body = MagicLinkTokenBody,
    responses(
        (status = 200, description = "The address of the link", body = MagicLinkInspectResponseBody),
        (status = 400, description = "invalid_request", body = crate::types::AuthErrorBody),
        (status = 409, description = "account_needs_board: a member without login email has this contact address", body = crate::types::AuthErrorBody),
        (status = 410, description = "link_invalid, link_expired or link_used", body = crate::types::AuthErrorBody),
        (status = 429, description = "rate_limited", body = crate::types::AuthErrorBody)
    ),
    tag = "auth"
)]
pub async fn magic_link_inspect(
    State(state): State<AppState>,
    AuthJson(body): AuthJson<MagicLinkTokenBody>,
) -> Result<Json<MagicLinkInspectResponseBody>, AuthError> {
    let hash = parse_token(&body.token).ok_or(AuthErrorCode::LinkInvalid)?;
    let target = state
        .db
        .inspect_magic_link(&hash, now_ms())
        .await
        .map_err(|e| internal("magic_link_inspect", e))?
        .map_err(link_problem)?;
    Ok(Json(MagicLinkInspectResponseBody {
        email: target.email,
        account_exists: target.account_exists,
    }))
}

/// Uses the link: the account of its address (created if there is none) is logged in, the
/// session of a cookie the request came with ends. Exactly one of concurrent uses succeeds.
#[utoipa::path(
    post,
    path = "/api/auth/magic_link_verify/",
    request_body = MagicLinkTokenBody,
    responses(
        (status = 200, description = "Logged in; sets the cookie __Host-qa_session", body = MagicLinkVerifyResponseBody),
        (status = 400, description = "invalid_request", body = crate::types::AuthErrorBody),
        (status = 409, description = "account_needs_board: a member without login email has this contact address; the link stays unused", body = crate::types::AuthErrorBody),
        (status = 410, description = "link_invalid, link_expired or link_used", body = crate::types::AuthErrorBody),
        (status = 429, description = "rate_limited", body = crate::types::AuthErrorBody)
    ),
    tag = "auth"
)]
pub async fn magic_link_verify(
    State(state): State<AppState>,
    MaybeSession(auth): MaybeSession,
    AuthJson(body): AuthJson<MagicLinkTokenBody>,
) -> Result<Response, AuthError> {
    let hash = parse_token(&body.token).ok_or(AuthErrorCode::LinkInvalid)?;
    let login = state
        .db
        .login_with_magic_link(&hash, auth.session(), now_ms())
        .await
        .map_err(|e| internal("magic_link_verify", e))?
        .map_err(link_problem)?;
    let body = Json(MagicLinkVerifyResponseBody {
        redirect_to: login.redirect_to,
        created: login.session.created,
    });
    logged_in(&state.auth, &login.session, body.into_response())
}
