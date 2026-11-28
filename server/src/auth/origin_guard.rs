//! Every request under `/api` that may change something must come from the website. The
//! cookie is `SameSite=Lax`, but sibling hosts such as `mm.` or `accounts.queer-augsburg.de`
//! are the same site and would send it along; their `Origin` is not ours.

use super::error::AuthError;
use super::AuthContext;
use crate::types::AuthErrorCode;
use axum::{
    extract::{Request, State},
    http::{header, Method},
    middleware::Next,
    response::{IntoResponse, Response},
};
use std::sync::Arc;

/// GET, HEAD and OPTIONS pass (they change nothing; the WebSocket checks its own origin).
/// Every other method needs an `Origin` that is one of `AuthContext::origins` (`uiOrigin` and
/// the configured `allowedOrigins`), else 403 `origin_rejected` before the handler runs.
pub async fn origin_guard(
    State(auth): State<Arc<AuthContext>>,
    request: Request,
    next: Next,
) -> Response {
    if matches!(
        *request.method(),
        Method::GET | Method::HEAD | Method::OPTIONS
    ) {
        return next.run(request).await;
    }
    let allowed = request
        .headers()
        .get(header::ORIGIN)
        .and_then(|origin| origin.to_str().ok())
        .is_some_and(|origin| auth.origin_allowed(origin));
    if allowed {
        next.run(request).await
    } else {
        AuthError::Code(AuthErrorCode::OriginRejected).into_response()
    }
}
