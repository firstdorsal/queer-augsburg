//! The answers of the routes under `/api/auth/` and of the origin guard when something is
//! wrong: `{"code", "message"}` (`AuthErrorBody`), with the status of the code.

use super::{MAGIC_LINK_LIFETIME_MS, MAX_PASSKEYS, MAX_PASSKEY_NAME_CHARS, MINUTE_MS};
use crate::types::{AuthErrorBody, AuthErrorCode};
use axum::{
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    Json,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthError {
    Code(AuthErrorCode),
    /// 429 with `Retry-After` in seconds.
    RateLimited {
        retry_after: u64,
    },
}

impl From<AuthErrorCode> for AuthError {
    fn from(code: AuthErrorCode) -> Self {
        AuthError::Code(code)
    }
}

impl AuthErrorCode {
    pub fn status(self) -> StatusCode {
        match self {
            AuthErrorCode::NoSession => StatusCode::UNAUTHORIZED,
            AuthErrorCode::InvalidEmail => StatusCode::BAD_REQUEST,
            AuthErrorCode::InvalidRedirect => StatusCode::BAD_REQUEST,
            AuthErrorCode::RateLimited => StatusCode::TOO_MANY_REQUESTS,
            AuthErrorCode::LinkInvalid => StatusCode::GONE,
            AuthErrorCode::LinkExpired => StatusCode::GONE,
            AuthErrorCode::LinkUsed => StatusCode::GONE,
            AuthErrorCode::CeremonyInvalid => StatusCode::BAD_REQUEST,
            AuthErrorCode::PasskeyRejected => StatusCode::UNAUTHORIZED,
            AuthErrorCode::PasskeyExists => StatusCode::CONFLICT,
            AuthErrorCode::TooManyPasskeys => StatusCode::CONFLICT,
            AuthErrorCode::InvalidName => StatusCode::BAD_REQUEST,
            AuthErrorCode::NotFound => StatusCode::NOT_FOUND,
            AuthErrorCode::OriginRejected => StatusCode::FORBIDDEN,
            AuthErrorCode::Internal => StatusCode::INTERNAL_SERVER_ERROR,
            AuthErrorCode::ReauthRequired => StatusCode::FORBIDDEN,
            AuthErrorCode::AccountNeedsBoard => StatusCode::CONFLICT,
            AuthErrorCode::InvalidRequest => StatusCode::BAD_REQUEST,
        }
    }

    /// The text the website shows for the code; the limits it names are the server's.
    pub fn message(self) -> String {
        let text = match self {
            AuthErrorCode::NoSession => "Du bist nicht angemeldet.",
            AuthErrorCode::InvalidEmail => "Bitte gib eine gültige E-Mail-Adresse ein.",
            AuthErrorCode::InvalidRedirect => "Ungültiges Weiterleitungsziel.",
            AuthErrorCode::RateLimited => {
                "Zu viele Versuche. Bitte warte kurz und versuche es dann noch einmal."
            }
            AuthErrorCode::LinkInvalid => {
                "Dieser Anmeldelink ist ungültig. Bitte fordere einen neuen an."
            }
            AuthErrorCode::LinkExpired => {
                return format!(
                    "Dieser Anmeldelink ist abgelaufen. Er gilt {} Minuten. Bitte fordere einen \
                     neuen an.",
                    MAGIC_LINK_LIFETIME_MS / MINUTE_MS
                )
            }
            AuthErrorCode::LinkUsed => {
                "Dieser Anmeldelink wurde schon benutzt. Bitte fordere einen neuen an."
            }
            AuthErrorCode::CeremonyInvalid => {
                "Das hat zu lange gedauert. Bitte versuche es noch einmal."
            }
            AuthErrorCode::PasskeyRejected => {
                "Dieser Passkey konnte nicht eingerichtet werden. Bitte versuche es noch einmal."
            }
            AuthErrorCode::PasskeyExists => "Dieser Passkey ist schon eingerichtet.",
            AuthErrorCode::TooManyPasskeys => {
                return format!("Du hast schon {MAX_PASSKEYS} Passkeys. Lösche zuerst einen.")
            }
            AuthErrorCode::InvalidName => {
                return format!("Der Name muss 1 bis {MAX_PASSKEY_NAME_CHARS} Zeichen lang sein.")
            }
            AuthErrorCode::NotFound => "Diesen Passkey gibt es nicht.",
            AuthErrorCode::OriginRejected => "Anfrage von einer fremden Seite abgelehnt.",
            AuthErrorCode::Internal => {
                "Es ist ein Fehler aufgetreten. Bitte versuche es später noch einmal."
            }
            AuthErrorCode::ReauthRequired => {
                "Zum Einrichten eines Passkeys musst du dich gerade erst angemeldet haben. Bitte \
                 melde dich ab und wieder an."
            }
            AuthErrorCode::AccountNeedsBoard => {
                "Für diese Adresse gibt es ein Mitgliedskonto ohne Anmeldeadresse. Bitte wende \
                 dich an den Vorstand."
            }
            AuthErrorCode::InvalidRequest => {
                "Die Anfrage passt nicht zu dieser Version der Seite. Bitte lade die Seite neu \
                 und versuche es noch einmal."
            }
        };
        text.to_string()
    }
}

/// The body of a code.
pub fn body(code: AuthErrorCode) -> AuthErrorBody {
    AuthErrorBody {
        code,
        message: code.message(),
    }
}

impl IntoResponse for AuthError {
    fn into_response(self) -> Response {
        match self {
            AuthError::Code(code) => (code.status(), Json(body(code))).into_response(),
            AuthError::RateLimited { retry_after } => {
                let code = AuthErrorCode::RateLimited;
                (
                    code.status(),
                    [(header::RETRY_AFTER, retry_after.max(1).to_string())],
                    Json(body(code)),
                )
                    .into_response()
            }
        }
    }
}

/// A database or other server failure: logged with the route and the error (ids only, never
/// an address or a token), answered with `internal`.
pub fn internal(route: &str, error: impl std::fmt::Display) -> AuthError {
    eprintln!("auth: {route} failed: {error:#}");
    AuthError::Code(AuthErrorCode::Internal)
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn parts(error: AuthError) -> (StatusCode, Option<String>, serde_json::Value) {
        let response = error.into_response();
        let status = response.status();
        let retry_after = response
            .headers()
            .get(header::RETRY_AFTER)
            .map(|value| value.to_str().unwrap().to_string());
        assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 16)
            .await
            .unwrap();
        (status, retry_after, serde_json::from_slice(&bytes).unwrap())
    }

    #[tokio::test]
    async fn a_code_is_its_status_and_a_json_body() {
        let (status, retry_after, body) = parts(AuthErrorCode::LinkUsed.into()).await;
        assert_eq!(status, StatusCode::GONE);
        assert_eq!(retry_after, None);
        assert_eq!(
            body,
            serde_json::json!({
                "code": "link_used",
                "message": "Dieser Anmeldelink wurde schon benutzt. Bitte fordere einen neuen an."
            })
        );
    }

    #[tokio::test]
    async fn rate_limited_names_the_wait() {
        let (status, retry_after, body) = parts(AuthError::RateLimited { retry_after: 7 }).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(retry_after.as_deref(), Some("7"));
        assert_eq!(body["code"], "rate_limited");
        let (_, retry_after, _) = parts(AuthError::RateLimited { retry_after: 0 }).await;
        assert_eq!(retry_after.as_deref(), Some("1"));
    }

    #[test]
    fn every_code_has_the_status_and_spelling_of_the_plan() {
        use AuthErrorCode::*;
        for (code, status, spelling) in [
            (NoSession, 401, "no_session"),
            (InvalidEmail, 400, "invalid_email"),
            (InvalidRedirect, 400, "invalid_redirect"),
            (RateLimited, 429, "rate_limited"),
            (LinkInvalid, 410, "link_invalid"),
            (LinkExpired, 410, "link_expired"),
            (LinkUsed, 410, "link_used"),
            (CeremonyInvalid, 400, "ceremony_invalid"),
            (PasskeyRejected, 401, "passkey_rejected"),
            (PasskeyExists, 409, "passkey_exists"),
            (TooManyPasskeys, 409, "too_many_passkeys"),
            (InvalidName, 400, "invalid_name"),
            (NotFound, 404, "not_found"),
            (OriginRejected, 403, "origin_rejected"),
            (Internal, 500, "internal"),
            (ReauthRequired, 403, "reauth_required"),
            (AccountNeedsBoard, 409, "account_needs_board"),
            (InvalidRequest, 400, "invalid_request"),
        ] {
            assert_eq!(code.status().as_u16(), status, "{code:?}");
            assert_eq!(serde_json::to_value(code).unwrap(), spelling);
            assert!(code.message().ends_with('.'), "{code:?}");
        }
    }

    /// The two refusals of a passkey step answer a member who is logged in and sets a passkey
    /// up: their texts speak of that, and send nobody to a login.
    #[test]
    fn the_texts_of_a_refused_passkey_step_fit_a_registration() {
        assert_eq!(
            AuthErrorCode::PasskeyRejected.message(),
            "Dieser Passkey konnte nicht eingerichtet werden. Bitte versuche es noch einmal."
        );
        assert_eq!(
            AuthErrorCode::CeremonyInvalid.message(),
            "Das hat zu lange gedauert. Bitte versuche es noch einmal."
        );
        for code in [
            AuthErrorCode::PasskeyRejected,
            AuthErrorCode::CeremonyInvalid,
        ] {
            let text = code.message().to_lowercase();
            assert!(!text.contains("anmeld") && !text.contains("link"), "{text}");
        }
    }

    /// The limits a text names are the constants the server enforces.
    #[test]
    fn the_texts_name_the_servers_limits() {
        assert_eq!(
            AuthErrorCode::LinkExpired.message(),
            format!(
                "Dieser Anmeldelink ist abgelaufen. Er gilt {} Minuten. Bitte fordere einen \
                 neuen an.",
                MAGIC_LINK_LIFETIME_MS / MINUTE_MS
            )
        );
        assert!(AuthErrorCode::LinkExpired
            .message()
            .contains("Er gilt 10 Minuten."));
        assert_eq!(
            AuthErrorCode::TooManyPasskeys.message(),
            format!("Du hast schon {MAX_PASSKEYS} Passkeys. Lösche zuerst einen.")
        );
        assert_eq!(
            AuthErrorCode::InvalidName.message(),
            format!("Der Name muss 1 bis {MAX_PASSKEY_NAME_CHARS} Zeichen lang sein.")
        );
    }
}
