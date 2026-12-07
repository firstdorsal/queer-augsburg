//! A login without mail for local development and browser automation. Routed only when the
//! config has `dev.enabled` (`router::build`), which the production template never renders.

use axum::{
    extract::State,
    http::HeaderMap,
    response::{IntoResponse, Response},
    Json,
};

use crate::{
    auth::{
        cookie::session_token_hash,
        device::device_from_headers,
        email::parse_login_email,
        error::{internal, AuthError},
        http::{logged_in, AuthJson},
        now_ms,
    },
    state::AppState,
    types::{AuthErrorCode, DevLoginRequestBody},
};

/// What a used link to `email` does: the account found or created, a session (method `Dev`).
#[utoipa::path(
    post,
    path = "/api/auth/dev_login/",
    request_body = DevLoginRequestBody,
    responses(
        (status = 200, description = "Logged in; sets the cookie __Host-qa_session", body = Object),
        (status = 400, description = "invalid_email or invalid_request; also the answer of a server without dev.enabled, where the route does not exist", body = crate::types::AuthErrorBody),
        (status = 409, description = "account_needs_board", body = crate::types::AuthErrorBody)
    ),
    tag = "auth"
)]
pub async fn dev_login(
    State(state): State<AppState>,
    headers: HeaderMap,
    AuthJson(body): AuthJson<DevLoginRequestBody>,
) -> Result<Response, AuthError> {
    let email = parse_login_email(&body.email).ok_or(AuthErrorCode::InvalidEmail)?;
    let replaced = session_token_hash(&headers, state.auth.secure_cookie());
    let device = device_from_headers(&headers);
    let session = state
        .db
        .dev_login(&email, device, replaced.as_ref(), now_ms())
        .await
        .map_err(|e| internal("dev_login", e))?
        .ok_or(AuthErrorCode::AccountNeedsBoard)?;
    logged_in(
        &state.auth,
        &session,
        Json(serde_json::json!({})).into_response(),
    )
}
