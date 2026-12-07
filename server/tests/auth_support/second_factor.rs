//! The second step of a login, in the place of the browser with its passkey and of the member
//! with an Authenticator-App: the ceremony of a link and a passkey's answer to it, the code
//! of a secret, a login by link with either, and the setup of the app at `/ich`.

use super::passkeys::{authenticator, next_peer, origin, register};
use super::{Answer, AuthTest, Call};
use axum::http::StatusCode;
use backend::auth::totp::{self, Secret};
use backend::db::DB;
use serde_json::{json, Value};
use url::Url;
use webauthn_authenticator_rs::{
    softpasskey::SoftPasskey, AuthenticatorBackend, WebauthnAuthenticator,
};
use webauthn_rs::prelude::RequestChallengeResponse;

/// What a login proves after its link.
pub enum Factor<'a> {
    /// The authenticator of one of the account's passkeys.
    Passkey(&'a mut SoftPasskey),
    /// The secret of the account's Authenticator-App.
    Totp(&'a Secret),
}

/// The time a code is the app's, its step, in milliseconds.
pub const STEP_MS: i64 = totp::STEP_SECONDS as i64 * 1000;

/// The code the Authenticator-App with `secret` shows at `now` (milliseconds).
pub fn totp_code(secret: &Secret, now: i64) -> String {
    totp::code_at(secret, now)
}

/// Six digits that are the app's code at no step within two of `now`'s.
pub fn wrong_code(secret: &Secret, now: i64) -> String {
    let near: Vec<String> = (-2..=2)
        .map(|steps| totp_code(secret, now + steps * STEP_MS))
        .collect();
    (0..)
        .map(|number| format!("{number:06}"))
        .find(|code| !near.contains(code))
        .unwrap()
}

/// `POST /api/auth/totp_register_start/` with the cookie.
pub async fn totp_start(test: &AuthTest, cookie: &str) -> Answer {
    test.call(
        Call::post("/api/auth/totp_register_start/", json!({}))
            .cookie(cookie)
            .peer(&next_peer()),
    )
    .await
}

/// `POST /api/auth/totp_register_finish/` with the cookie and the code.
pub async fn totp_finish(test: &AuthTest, cookie: &str, code: &str) -> Answer {
    test.call(
        Call::post("/api/auth/totp_register_finish/", json!({"code": code}))
            .cookie(cookie)
            .peer(&next_peer()),
    )
    .await
}

/// `POST /api/auth/totp_delete/` with the cookie.
pub async fn totp_delete(test: &AuthTest, cookie: &str) -> Answer {
    test.call(
        Call::post("/api/auth/totp_delete/", json!({}))
            .cookie(cookie)
            .peer(&next_peer()),
    )
    .await
}

/// The secret of a start's answer, as an app reads it from the QR code.
pub fn secret_of(start: &Value) -> Secret {
    let url = start["otpauth_url"].as_str().unwrap();
    let read = totp_rs::Totp::from_url(url).unwrap();
    Secret::from_stored(read.secret().as_bytes()).unwrap()
}

/// A moment whose code no neighbouring step has: the codes of the step before it, of its own,
/// of the next and of the one after are four. So the code of each of them is matched as that
/// step's (of two steps with one code the later is the match). Waits a step in the rare case.
pub async fn a_step_of_its_own(secret: &Secret) -> i64 {
    loop {
        let now = backend::auth::now_ms();
        let mut codes: Vec<String> = (-1..=2)
            .map(|steps| totp_code(secret, now + steps * STEP_MS))
            .collect();
        codes.sort();
        codes.dedup();
        if codes.len() == 4 {
            return now;
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
}

/// Sets the Authenticator-App of the cookie's account up through the routes, as the member does
/// at `/ich`: the start, then a code the app shows. The cookie must be a full login of the
/// last 15 minutes. The setup confirms with the code of the step before the server's, which is
/// taken (a step either way), so the code of every step from the server's on is unused, as the
/// app's codes are after a setup a while ago. Its secret.
///
/// What a confirmation does comes with it, as at `/ich`: the session has proven the app, the
/// account's other sessions that proved no second factor end, and the notice is written (and
/// mailed at once if the app is the account's first second factor). A test that needs a
/// confirmed app without them takes [`authenticator_app_row`].
///
/// A refusal of the code is taken for the server's clock passing into the next step, two after
/// the code, and tried again; after three the setup fails with the answer.
pub async fn authenticator_app(test: &AuthTest, cookie: &str) -> Secret {
    let start = totp_start(test, cookie).await;
    assert_eq!(start.status, StatusCode::OK, "{}", start.text());
    let secret = secret_of(&start.json());
    for _ in 0..3 {
        let now = a_step_of_its_own(&secret).await;
        let finish = totp_finish(test, cookie, &totp_code(&secret, now - STEP_MS)).await;
        match finish.status {
            StatusCode::CREATED => return secret,
            StatusCode::UNAUTHORIZED if finish.code() == "second_factor_rejected" => {}
            other => panic!("{other}: {}", finish.text()),
        }
    }
    panic!("the setup refused the app's code three times")
}

/// `POST /api/auth/magic_link_inspect/` for the link.
pub async fn inspect(test: &AuthTest, token: &str) -> Answer {
    test.call(
        Call::post("/api/auth/magic_link_inspect/", json!({"token": token})).peer(&next_peer()),
    )
    .await
}

/// Gives the account of `email` an Authenticator-App whose setup a code confirmed two steps
/// before `now`, by writing its row. Its secret.
///
/// For what the routes ([`authenticator_app`]) cannot give: a time of the test's own, as the
/// store's tests at `T0` need (a route takes the clock's); an account whose sessions that
/// proved no second factor stay live, as an older server leaves them during a way back (the
/// confirmation ends them); and a confirmed app with neither its notice nor a proven session,
/// for the tests of the login that count the mails and rows a login writes.
pub async fn authenticator_app_row(db: &DB, email: &str, now: i64) -> Secret {
    let secret = totp::new_secret();
    let stored = sqlx::query(
        "INSERT INTO totp_secrets (user_id, secret, created_at, confirmed_at, last_used_step) \
         SELECT _id, $2, $3, $3, $3 / $4 - 2 FROM users WHERE email = $1",
    )
    .bind(email)
    .bind(&secret.as_bytes()[..])
    .bind(now)
    .bind(STEP_MS)
    .execute(&db.pool)
    .await
    .unwrap()
    .rows_affected();
    assert_eq!(stored, 1, "{email} has an account");
    secret
}

/// Gives the account of `email` an Authenticator-App whose setup no code confirmed yet: a
/// secret that is no second factor. Its secret. The start of a setup ([`totp_start`]) does
/// the same with a session's cookie; this writes the row, for a test that has no full login
/// of the account at hand and must not make one.
pub async fn unconfirmed_app(db: &DB, email: &str, now: i64) -> Secret {
    let secret = totp::new_secret();
    let stored = sqlx::query(
        "INSERT INTO totp_secrets (user_id, secret, created_at) \
         SELECT _id, $2, $3 FROM users WHERE email = $1",
    )
    .bind(email)
    .bind(&secret.as_bytes()[..])
    .bind(now)
    .execute(&db.pool)
    .await
    .unwrap()
    .rows_affected();
    assert_eq!(stored, 1, "{email} has an account");
    secret
}

/// The account of `email` with one passkey "Handy": the cookie of the session that registered
/// it (which proved it by that), the passkey's authenticator, and the browser's credential.
pub async fn account_with_passkey(test: &AuthTest, email: &str) -> (String, SoftPasskey, Value) {
    let cookie = test.login_by_link(email).await;
    let mut key = authenticator();
    let credential = register(test, &cookie, &mut key, "Handy").await;
    (cookie, key, credential)
}

/// `POST /api/auth/passkey_second_factor_start/` for the link.
pub async fn second_factor_start(test: &AuthTest, token: &str) -> Answer {
    test.call(
        Call::post(
            "/api/auth/passkey_second_factor_start/",
            json!({"token": token}),
        )
        .peer(&next_peer()),
    )
    .await
}

fn challenge(options: &Value) -> RequestChallengeResponse {
    serde_json::from_value(json!({"publicKey": options})).unwrap()
}

/// What the browser hands `startAuthentication`, and what it sends back.
pub fn passkey_answer(authenticator: &mut SoftPasskey, options: &Value) -> Value {
    let response = authenticator
        .do_authentication(origin(), challenge(options))
        .unwrap();
    serde_json::to_value(response).unwrap()
}

/// [`passkey_answer`] as a page of `origin` would get it: the authenticator signs `origin` into the
/// client data. A browser does not let a page of another site ask for this relying party, so
/// the browser's checks are left out here; the server must refuse it all the same.
pub fn passkey_answer_on(authenticator: &mut SoftPasskey, options: &Value, origin: &str) -> Value {
    let response = authenticator
        .perform_auth(
            Url::parse(origin).unwrap(),
            challenge(options).public_key,
            60_000,
        )
        .unwrap();
    serde_json::to_value(response).unwrap()
}

/// The `second_factor` of a verify: the passkey's answer to a ceremony.
pub fn given_passkey(ceremony_id: &str, credential: Value) -> Value {
    json!({"passkey": {"ceremony_id": ceremony_id, "credential": credential}})
}

/// Starts the passkey step of the link and answers it with `authenticator`: the
/// `second_factor` of the verify.
pub async fn passkey_step(test: &AuthTest, token: &str, authenticator: &mut SoftPasskey) -> Value {
    let start = second_factor_start(test, token).await;
    assert_eq!(start.status, StatusCode::OK, "{}", start.text());
    let start = start.json();
    given_passkey(
        start["ceremony_id"].as_str().unwrap(),
        passkey_answer(authenticator, &start["options"]),
    )
}

/// `POST /api/auth/magic_link_verify/` with the link and, if given, a second factor.
pub async fn verify(test: &AuthTest, token: &str, second_factor: Option<Value>) -> Answer {
    test.call(verify_call(token, second_factor).peer(&next_peer()))
        .await
}

/// The request of [`verify`], for a test that sends it with a cookie or from a task.
pub fn verify_call(token: &str, second_factor: Option<Value>) -> Call {
    let body = match second_factor {
        Some(second_factor) => json!({"token": token, "second_factor": second_factor}),
        None => json!({"token": token}),
    };
    Call::post("/api/auth/magic_link_verify/", body)
}

/// A row of `sessions` as a server wrote it that asks for no second factor, live for a day:
/// by a mailed link alone (`MagicLink`), or by a passkey alone (`Passkey`, which names the
/// account's passkey `passkey`), as a release with that login wrote it. The cookie's value.
pub async fn session_without_second_factor(
    test: &AuthTest,
    email: &str,
    method: &str,
    passkey: Option<&str>,
) -> String {
    let token = backend::auth::tokens::new_token();
    let stored = sqlx::query(
        "INSERT INTO sessions (token_hash, user_id, method, credential_id, created_at, \
             last_seen_at, idle_expires_at, absolute_expires_at) \
         SELECT $1, u._id, $3::session_method, \
             (SELECT c._id FROM webauthn_credentials c WHERE c.user_id = u._id AND c.name = $4), \
             $5, $5, $5 + 86400000, $5 + 2 * 86400000::bigint \
         FROM users u WHERE u.email = $2",
    )
    .bind(&token.hash[..])
    .bind(email)
    .bind(method)
    .bind(passkey)
    .bind(backend::auth::now_ms())
    .execute(&test.db.pool)
    .await
    .unwrap()
    .rows_affected();
    assert_eq!(stored, 1, "{email} has an account");
    token.value
}

impl AuthTest {
    /// A session as a login with a second factor makes it: a mailed link, then `factor`.
    /// Returns the cookie's value.
    pub async fn login_by_link_with(&self, email: &str, factor: Factor<'_>) -> String {
        let token = self.link_for(email).await;
        let second_factor = match factor {
            Factor::Passkey(authenticator) => passkey_step(self, &token, authenticator).await,
            Factor::Totp(secret) => json!({"totp": totp_code(secret, backend::auth::now_ms())}),
        };
        let answer = verify(self, &token, Some(second_factor)).await;
        assert_eq!(answer.status, StatusCode::OK, "{}", answer.text());
        answer.session_cookie().unwrap()
    }
}
