use axum::{
    extract::FromRequestParts,
    http::{request::Parts, StatusCode},
    response::{IntoResponse, Response},
};

use crate::{
    auth::{http::session_of, Auth},
    state::AppState,
};

/// The session of the request's `__Host-qa_session` cookie, for the routes outside
/// `/api/auth/`. Never refuses a request for a missing or dead session: the handlers decide.
/// A failed lookup is a 500 in the text these routes answer with; the login's own routes use
/// `auth::http`'s extractors, which answer `{"code", "message"}`.
pub struct AuthExtractor(pub Auth);

impl FromRequestParts<AppState> for AuthExtractor {
    type Rejection = Response;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        match session_of(&state.db, &state.auth, &parts.headers).await {
            Ok(auth) => Ok(AuthExtractor(auth)),
            Err(e) => {
                eprintln!("auth: session lookup failed: {e:#}");
                Err((StatusCode::INTERNAL_SERVER_ERROR, "Datenbankfehler").into_response())
            }
        }
    }
}
