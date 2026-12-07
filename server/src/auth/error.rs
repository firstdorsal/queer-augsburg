//! The answers of the routes under `/api/auth/` and of the origin guard when something is
//! wrong: `{"code", "message"}` (`AuthErrorBody`), with the status of the code.

use super::{
    HOUR_MS, MAGIC_LINK_LIFETIME_MS, MAX_PASSKEYS, MAX_PASSKEY_NAME_CHARS, MINUTE_MS,
    RECENT_LOGIN_MS, SECOND_FACTOR_FAILURES_PER_LINK, TOTP_FAILURE_WINDOW_MS,
};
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
    /// The account's Authenticator-App is blocked after too many wrong codes: the answer to
    /// a code that was not looked at for that, and to the wrong code that set the block. It
    /// has the status and code of `second_factor_rejected`, or of `link_void` if that wrong
    /// code was also the link's last (the page must offer a new link), and a text of its own
    /// that names the block ([`totp_blocked_message`]).
    TotpBlocked {
        link_void: bool,
    },
    /// The code that was to confirm the setup of an Authenticator-App is not the app's: the
    /// status and code of `second_factor_rejected`, with a text of its own
    /// ([`totp_setup_rejected_message`]), since that code's text speaks of a link.
    TotpSetupRejected,
    /// The account has no Authenticator-App that a code confirmed: the status and code of
    /// `not_found`, with a text of its own ([`totp_not_found_message`]), since that
    /// code's text speaks of a passkey.
    TotpNotFound,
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
            AuthErrorCode::SecondFactorRequired => StatusCode::UNAUTHORIZED,
            AuthErrorCode::SecondFactorRejected => StatusCode::UNAUTHORIZED,
            AuthErrorCode::LinkVoid => StatusCode::GONE,
            AuthErrorCode::SessionNotFound => StatusCode::NOT_FOUND,
            AuthErrorCode::TotpExists => StatusCode::CONFLICT,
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
                return format!(
                    "Um einen Passkey oder die Authenticator-App einzurichten oder zu \
                     entfernen, musst du dich in den letzten {} Minuten angemeldet haben. Bitte \
                     melde dich neu an.",
                    RECENT_LOGIN_MS / MINUTE_MS
                )
            }
            AuthErrorCode::AccountNeedsBoard => {
                "Für diese Adresse gibt es ein Mitgliedskonto ohne Anmeldeadresse. Bitte wende \
                 dich an den Vorstand."
            }
            AuthErrorCode::InvalidRequest => {
                "Die Anfrage passt nicht zu dieser Version der Seite. Bitte lade die Seite neu \
                 und versuche es noch einmal."
            }
            // Also what a page from before the second step shows: it knows no such step, so
            // the text says how to get the page that does. The link is still usable.
            AuthErrorCode::SecondFactorRequired => {
                "Für dein Konto ist ein zweiter Schritt bei der Anmeldung eingerichtet: ein \
                 Passkey oder ein Code aus einer Authenticator-App. Bitte lade die Seite neu \
                 und öffne den Link aus der E-Mail noch einmal."
            }
            AuthErrorCode::SecondFactorRejected => {
                return format!(
                    "Der Passkey oder der Code wurde nicht angenommen. Bitte versuche es noch \
                     einmal. Nach {SECOND_FACTOR_FAILURES_PER_LINK} falschen Versuchen brauchst \
                     du einen neuen Anmeldelink."
                )
            }
            AuthErrorCode::LinkVoid => {
                return format!(
                    "Dieser Anmeldelink gilt nicht mehr, weil der zweite Schritt der Anmeldung \
                     damit {SECOND_FACTOR_FAILURES_PER_LINK}-mal nicht geklappt hat. Bitte \
                     fordere einen neuen an."
                )
            }
            AuthErrorCode::SessionNotFound => "Diese Anmeldung gibt es nicht mehr.",
            AuthErrorCode::TotpExists => {
                "Für dein Konto ist schon eine Authenticator-App eingerichtet. Entferne sie, \
                 bevor du eine neue einrichtest."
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

/// What [`AuthError::TotpBlocked`] says instead of the text of its code. The block ends with
/// the time the wrong codes are counted in, which began at the first of them, so "up to" that
/// many hours.
pub fn totp_blocked_message() -> String {
    format!(
        "Für dein Konto wurden zu viele falsche Codes eingegeben. Deshalb wird bis zu {} \
         Stunden lang kein Code aus deiner Authenticator-App angenommen. Prüfe, ob die Uhr \
         deines Telefons richtig geht. Hast du auch einen Passkey eingerichtet, verwende ihn; \
         sonst wende dich an den Vorstand.",
        TOTP_FAILURE_WINDOW_MS / HOUR_MS
    )
}

/// What [`AuthError::TotpSetupRejected`] says instead of the text of its code.
pub fn totp_setup_rejected_message() -> String {
    "Der Code wurde nicht angenommen. Gib den Code ein, den die Authenticator-App gerade \
     zeigt, und prüfe, ob die Uhr deines Telefons richtig geht."
        .to_string()
}

/// What [`AuthError::TotpNotFound`] says instead of the text of its code.
pub fn totp_not_found_message() -> String {
    "Für dein Konto ist keine Authenticator-App eingerichtet.".to_string()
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
            AuthError::TotpBlocked { link_void } => {
                let code = if link_void {
                    AuthErrorCode::LinkVoid
                } else {
                    AuthErrorCode::SecondFactorRejected
                };
                let message = totp_blocked_message();
                (code.status(), Json(AuthErrorBody { code, message })).into_response()
            }
            AuthError::TotpSetupRejected => {
                let code = AuthErrorCode::SecondFactorRejected;
                let message = totp_setup_rejected_message();
                (code.status(), Json(AuthErrorBody { code, message })).into_response()
            }
            AuthError::TotpNotFound => {
                let code = AuthErrorCode::NotFound;
                let message = totp_not_found_message();
                (code.status(), Json(AuthErrorBody { code, message })).into_response()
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

    /// Every code with its status and its spelling. The `match` is there for the compiler:
    /// it refuses a code that this list would lack.
    fn codes() -> Vec<(AuthErrorCode, u16, &'static str)> {
        use AuthErrorCode::*;
        let listed = |code: AuthErrorCode| match code {
            NoSession | InvalidEmail | InvalidRedirect | RateLimited | LinkInvalid
            | LinkExpired | LinkUsed | CeremonyInvalid | PasskeyRejected | PasskeyExists
            | TooManyPasskeys | InvalidName | NotFound | OriginRejected | Internal
            | ReauthRequired | AccountNeedsBoard | InvalidRequest | SecondFactorRequired
            | SecondFactorRejected | LinkVoid | SessionNotFound | TotpExists => code,
        };
        [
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
            (SecondFactorRequired, 401, "second_factor_required"),
            (SecondFactorRejected, 401, "second_factor_rejected"),
            (LinkVoid, 410, "link_void"),
            (SessionNotFound, 404, "session_not_found"),
            (TotpExists, 409, "totp_exists"),
        ]
        .map(|(code, status, spelling)| (listed(code), status, spelling))
        .to_vec()
    }

    #[test]
    fn every_code_has_the_status_and_spelling_of_the_plan() {
        let codes = codes();
        assert_eq!(codes.len(), 23);
        for (code, status, spelling) in codes {
            assert_eq!(code.status().as_u16(), status, "{code:?}");
            assert_eq!(serde_json::to_value(code).unwrap(), spelling);
            assert!(code.message().ends_with('.'), "{code:?}");
        }
    }

    /// `passkey_rejected` answers a member who is logged in and sets a passkey up, and
    /// `ceremony_invalid` that member and one in the passkey step of a login: neither text
    /// speaks of a login or a link, so each fits where it is shown.
    #[test]
    fn the_texts_of_a_refused_passkey_step_name_neither_a_login_nor_a_link() {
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
        assert_eq!(
            AuthErrorCode::ReauthRequired.message(),
            "Um einen Passkey oder die Authenticator-App einzurichten oder zu entfernen, musst \
             du dich in den letzten 15 Minuten angemeldet haben. Bitte melde dich neu an."
        );
        assert_eq!(RECENT_LOGIN_MS, 15 * MINUTE_MS);
        assert_eq!(SECOND_FACTOR_FAILURES_PER_LINK, 5);
        assert!(AuthErrorCode::SecondFactorRejected
            .message()
            .contains("Nach 5 falschen Versuchen brauchst du einen neuen Anmeldelink."));
        assert!(AuthErrorCode::LinkVoid
            .message()
            .contains("damit 5-mal nicht geklappt"));
        assert_eq!(TOTP_FAILURE_WINDOW_MS, 24 * HOUR_MS);
        assert!(totp_blocked_message().contains("bis zu 24 Stunden lang"));
    }

    /// A page from before the second step shows the server's text when its click on "Als …
    /// anmelden" is refused for an account with a second factor: the text says what the
    /// account needs and how to get the page that asks for it.
    #[test]
    fn the_text_of_a_missing_second_factor_helps_a_page_that_knows_no_second_step() {
        assert_eq!(
            AuthErrorCode::SecondFactorRequired.message(),
            "Für dein Konto ist ein zweiter Schritt bei der Anmeldung eingerichtet: ein \
             Passkey oder ein Code aus einer Authenticator-App. Bitte lade die Seite neu und \
             öffne den Link aus der E-Mail noch einmal."
        );
    }

    /// The block of the Authenticator-App is answered with the code and the status of a
    /// refused second factor, or of a void link when the wrong code that set it was also the
    /// link's last, and with a text of its own that names the block, the phone's clock, the
    /// passkey and the board.
    #[tokio::test]
    async fn a_blocked_authenticator_app_answers_with_its_own_text() {
        let (status, retry_after, blocked) =
            parts(AuthError::TotpBlocked { link_void: false }).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(retry_after, None);
        assert_eq!(blocked["code"], "second_factor_rejected");
        assert_eq!(
            blocked["message"],
            "Für dein Konto wurden zu viele falsche Codes eingegeben. Deshalb wird bis zu 24 \
             Stunden lang kein Code aus deiner Authenticator-App angenommen. Prüfe, ob die Uhr \
             deines Telefons richtig geht. Hast du auch einen Passkey eingerichtet, verwende \
             ihn; sonst wende dich an den Vorstand."
        );
        assert_eq!(blocked["message"], totp_blocked_message());
        let (_, _, refused) = parts(AuthErrorCode::SecondFactorRejected.into()).await;
        assert_eq!(refused["code"], "second_factor_rejected");
        assert_ne!(refused["message"], blocked["message"]);

        let (status, _, with_the_link) = parts(AuthError::TotpBlocked { link_void: true }).await;
        assert_eq!(status, StatusCode::GONE);
        assert_eq!(with_the_link["code"], "link_void");
        assert_eq!(with_the_link["message"], blocked["message"]);
    }

    /// The texts of the Authenticator-App's own routes carry the code a page handles, and
    /// say nothing of a link or a passkey: a wrong confirming code, a removal without an app,
    /// a second setup.
    #[tokio::test]
    async fn the_authenticator_apps_refusals_have_texts_of_their_own() {
        let (status, _, rejected) = parts(AuthError::TotpSetupRejected).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(rejected["code"], "second_factor_rejected");
        assert_eq!(
            rejected["message"],
            "Der Code wurde nicht angenommen. Gib den Code ein, den die Authenticator-App \
             gerade zeigt, und prüfe, ob die Uhr deines Telefons richtig geht."
        );
        let (status, _, missing) = parts(AuthError::TotpNotFound).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(missing["code"], "not_found");
        assert_eq!(
            missing["message"],
            "Für dein Konto ist keine Authenticator-App eingerichtet."
        );
        assert_eq!(
            AuthErrorCode::TotpExists.message(),
            "Für dein Konto ist schon eine Authenticator-App eingerichtet. Entferne sie, bevor \
             du eine neue einrichtest."
        );
        for text in [
            rejected["message"].as_str().unwrap().to_string(),
            missing["message"].as_str().unwrap().to_string(),
            AuthErrorCode::TotpExists.message(),
        ] {
            let lower = text.to_lowercase();
            assert!(
                !lower.contains("link") && !lower.contains("passkey"),
                "{text}"
            );
        }
    }

    /// The member's word for it is "Authenticator-App": no text says "TOTP", whichever code
    /// it is the text of.
    #[test]
    fn no_text_says_totp() {
        let mut texts = vec![
            totp_blocked_message(),
            totp_setup_rejected_message(),
            totp_not_found_message(),
        ];
        texts.extend(codes().into_iter().map(|(code, _, _)| code.message()));
        assert_eq!(texts.len(), 26);
        for text in texts {
            assert!(!text.to_lowercase().contains("totp"), "{text}");
            assert!(text.ends_with('.'), "{text}");
        }
    }
}
