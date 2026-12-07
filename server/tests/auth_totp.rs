//! The Authenticator-App of an account through its routes (`methods/auth_totp.rs`): its setup,
//! which a code confirms, its removal, the purge of setups whose code never came, what each
//! does to the account's sessions and notices, and the rules they share with the passkey
//! routes: a full login of the last 15 minutes, and a session that is a login. Also that no
//! answer of the server holds the secret but the start's.
//!
//! The pools of this file fit a database with Postgres's default of 100 connections (three of
//! them kept for superusers), which is what CI's service has, with every test of the file
//! running at once: seven tests on pools of five (35) and the ten others on the usual four
//! (40), 75 at most.

#![forbid(unsafe_code)]

use axum::http::StatusCode;
use backend::auth::error::{totp_not_found_message, totp_setup_rejected_message};
use backend::auth::housekeeping::every_hour;
use backend::auth::{now_ms, Revocation, RECENT_LOGIN_MS, TOTP_PENDING_MS};
use serde_json::{json, Value};

mod auth_support;
mod db_support;
mod drop_guard;
use auth_support::passkeys::{authenticator, create, next_peer, register, register_start};
use auth_support::second_factor::{
    a_step_of_its_own, authenticator_app, inspect, secret_of, session_without_second_factor,
    totp_code, totp_delete, totp_finish, totp_start, verify, verify_call, wrong_code, Factor,
    STEP_MS,
};
use auth_support::store::until_lock_waits;
use auth_support::{holding, revoked, sent, told, Answer, AuthTest, Call};

const ANNA: &str = "anna@example.org";
const TOTP_ADDED: &str = "Authenticator-App für dein Konto bei Queer Augsburg eingerichtet";
const TOTP_REMOVED: &str = "Authenticator-App von deinem Konto bei Queer Augsburg entfernt";
const TOTP_BLOCKED: &str = "Codes deiner Authenticator-App für Queer Augsburg gesperrt";
const ACCOUNT_CHANGED: &str = "Dein Konto bei Queer Augsburg wurde geändert";
const FIRST: &str = "Ab jetzt braucht jede Anmeldung diesen zweiten Schritt. Warst du das \
                     nicht, wende dich an den Vorstand: Nur er kann ihn wieder entfernen.";

/// `GET /api/auth/totp/` with the cookie.
async fn totp_get(test: &AuthTest, cookie: &str) -> Answer {
    test.call(Call::get("/api/auth/totp/").cookie(cookie)).await
}

/// The second factors of the account of `email` as the page of a new link to it names them.
async fn factors_of(test: &AuthTest, email: &str) -> Value {
    let token = test.link_for(email).await;
    let inspected = inspect(test, &token).await;
    assert_eq!(inspected.status, StatusCode::OK, "{}", inspected.text());
    inspected.json()["second_factors"].clone()
}

/// The app's row of the account of `email`: its secret, when it was confirmed, the step of its
/// last accepted code. `None` without one.
async fn app_row(test: &AuthTest, email: &str) -> Option<(Vec<u8>, Option<i64>, Option<i64>)> {
    sqlx::query_as(
        "SELECT t.secret, t.confirmed_at, t.last_used_step FROM totp_secrets t \
         JOIN users u ON u._id = t.user_id WHERE u.email = $1",
    )
    .bind(email)
    .fetch_optional(&test.db.pool)
    .await
    .unwrap()
}

/// The kinds of the notices written so far, oldest first.
async fn notice_kinds(test: &AuthTest) -> Vec<String> {
    sqlx::query_scalar("SELECT kind::text FROM account_notices ORDER BY id")
        .fetch_all(&test.db.pool)
        .await
        .unwrap()
}

/// The start gives the secret as text and as the URL of a QR code; until a code of it comes,
/// it is no second factor and a wrong code changes nothing. The right code sets the app up:
/// `GET totp/` names its time, a link's page names it, the session that confirmed it has
/// proven it, and the login email is told at once that every login needs the second step from
/// now on. The confirming code logs nobody in, the code of the step after it does.
#[tokio::test]
async fn an_app_is_set_up_by_a_code_and_is_a_second_factor_from_then_on() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let cookie = test.login_by_link(ANNA).await;
    let nothing = totp_get(&test, &cookie).await;
    assert_eq!(nothing.status, StatusCode::OK);
    assert_eq!(nothing.json(), json!({"confirmed_at": null}));

    let start = totp_start(&test, &cookie).await;
    assert_eq!(start.status, StatusCode::OK, "{}", start.text());
    let start = start.json();
    let text = start["secret"].as_str().unwrap();
    assert_eq!(text.len(), 32);
    assert_eq!(
        start["otpauth_url"],
        format!(
            "otpauth://totp/Queer%20Augsburg:anna%40example.org?secret={text}\
             &issuer=Queer%20Augsburg"
        )
    );
    let secret = secret_of(&start);
    assert_eq!(secret.base32(), text);
    let (stored, confirmed_at, step) = app_row(&test, ANNA).await.unwrap();
    assert_eq!(
        (stored.as_slice(), confirmed_at, step),
        (&secret.as_bytes()[..], None, None)
    );
    assert_eq!(
        totp_get(&test, &cookie).await.json()["confirmed_at"],
        Value::Null
    );
    assert_eq!(factors_of(&test, ANNA).await, json!([]));

    // A wrong code: its own text, which speaks of no link, and nothing changes.
    let now = a_step_of_its_own(&secret).await;
    let wrong = totp_finish(&test, &cookie, &wrong_code(&secret, now)).await;
    assert_eq!(
        (wrong.status, wrong.code()),
        (
            StatusCode::UNAUTHORIZED,
            "second_factor_rejected".to_string()
        )
    );
    assert_eq!(wrong.json()["message"], totp_setup_rejected_message());
    assert_eq!(app_row(&test, ANNA).await.unwrap().1, None);
    assert!(notice_kinds(&test).await.is_empty());
    // A code that is no code at all is no request of the page.
    let malformed = totp_finish(&test, &cookie, "12345").await;
    assert_eq!(
        (malformed.status, malformed.code()),
        (StatusCode::BAD_REQUEST, "invalid_request".to_string())
    );

    let mails_before = test.mailer.mails().len();
    let confirming_code = totp_code(&secret, now);
    let finish = totp_finish(&test, &cookie, &confirming_code).await;
    assert_eq!(finish.status, StatusCode::CREATED, "{}", finish.text());
    let confirmed_at = finish.json()["confirmed_at"].as_i64().unwrap();
    assert!(confirmed_at >= now);
    assert_eq!(
        totp_get(&test, &cookie).await.json(),
        json!({"confirmed_at": confirmed_at})
    );
    let (_, stored_confirmed, stored_step) = app_row(&test, ANNA).await.unwrap();
    assert_eq!(
        (stored_confirmed, stored_step),
        (Some(confirmed_at), Some(now / STEP_MS))
    );
    assert_eq!(
        test.session(&cookie).await.unwrap()["second_factor"],
        "Totp"
    );
    // The first second factor's notice goes out at once.
    let told = test.mails_to(ANNA, TOTP_ADDED, 1).remove(0);
    assert!(told.text.contains(FIRST), "{}", told.text);
    assert_eq!(test.mailer.mails().len(), mails_before + 1);
    assert_eq!(factors_of(&test, ANNA).await, json!(["Totp"]));
    let user: String = test.scalar("SELECT _id FROM users").await;
    assert_eq!(
        test.db.second_factors_of(&user).await.unwrap(),
        [backend::types::SecondFactorKind::Totp]
    );

    // The code that confirmed it is used: with a link it is a wrong one.
    let token = test.link_for(ANNA).await;
    let used = verify(&test, &token, Some(json!({"totp": confirming_code}))).await;
    assert_eq!(
        (used.status, used.code()),
        (
            StatusCode::UNAUTHORIZED,
            "second_factor_rejected".to_string()
        )
    );
    // The next step's code (an app a step ahead) logs in.
    let next = verify(
        &test,
        &token,
        Some(json!({"totp": totp_code(&secret, now + STEP_MS)})),
    )
    .await;
    assert_eq!(next.status, StatusCode::OK, "{}", next.text());
    let by_code = next.session_cookie().unwrap();
    assert_eq!(
        test.session(&by_code).await.unwrap()["second_factor"],
        "Totp"
    );
    test.drop().await;
}

/// A second start replaces a setup that waits for its code: the first secret's code confirms
/// nothing. Beside a confirmed app no setup starts and none is confirmed again, and the
/// stored secret stays.
#[tokio::test]
async fn a_second_start_replaces_the_setup_and_none_starts_beside_a_confirmed_app() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let cookie = test.login_by_link(ANNA).await;
    let first = secret_of(&totp_start(&test, &cookie).await.json());
    let second = secret_of(&totp_start(&test, &cookie).await.json());
    assert_ne!(first.as_bytes(), second.as_bytes());
    assert_eq!(
        app_row(&test, ANNA).await.unwrap().0,
        second.as_bytes().to_vec()
    );
    let now = a_step_of_its_own(&second).await;
    let replaced = totp_finish(&test, &cookie, &totp_code(&first, now)).await;
    assert_eq!(
        (replaced.status, replaced.code()),
        (
            StatusCode::UNAUTHORIZED,
            "second_factor_rejected".to_string()
        )
    );
    let finish = totp_finish(&test, &cookie, &totp_code(&second, now)).await;
    assert_eq!(finish.status, StatusCode::CREATED, "{}", finish.text());

    let again = totp_start(&test, &cookie).await;
    assert_eq!(
        (again.status, again.code()),
        (StatusCode::CONFLICT, "totp_exists".to_string())
    );
    assert_eq!(
        again.json()["message"],
        backend::types::AuthErrorCode::TotpExists.message()
    );
    let confirmed_again = totp_finish(&test, &cookie, &totp_code(&second, now + STEP_MS)).await;
    assert_eq!(
        (confirmed_again.status, confirmed_again.code()),
        (StatusCode::CONFLICT, "totp_exists".to_string())
    );
    let (stored, confirmed_at, step) = app_row(&test, ANNA).await.unwrap();
    assert_eq!(stored, second.as_bytes().to_vec());
    assert!(confirmed_at.is_some());
    assert_eq!(step, Some(now / STEP_MS));
    assert_eq!(notice_kinds(&test).await, ["TotpAdded"]);
    test.drop().await;
}

/// A setup is confirmed within 15 minutes of its start; at their end its code confirms
/// nothing (400 `ceremony_invalid`, as a passkey's ceremony that took too long), and the
/// hourly purge removes it. A younger setup and a confirmed app stay. After the purge a new
/// start works, and a finish without any start is answered like a late one.
#[tokio::test]
async fn a_setup_waits_fifteen_minutes_for_its_code_and_is_purged_after_them() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let anna = test.login_by_link(ANNA).await;
    let bob = test.login_by_link("bob@example.org").await;
    let carla = test.login_by_link("carla@example.org").await;
    let dora = test.login_by_link("dora@example.org").await;
    let late = secret_of(&totp_start(&test, &anna).await.json());
    totp_start(&test, &bob).await;
    authenticator_app(&test, &carla).await;
    test.execute(&format!(
        "UPDATE totp_secrets SET created_at = created_at - {TOTP_PENDING_MS} \
         WHERE user_id = (SELECT _id FROM users WHERE email = '{ANNA}') \
            OR confirmed_at IS NOT NULL"
    ))
    .await;
    let not_started = |answer: Answer| {
        assert_eq!(
            (answer.status, answer.code()),
            (StatusCode::BAD_REQUEST, "ceremony_invalid".to_string()),
            "{}",
            answer.text()
        );
    };
    not_started(totp_finish(&test, &anna, &totp_code(&late, now_ms())).await);
    not_started(totp_finish(&test, &dora, "123456").await);
    assert!(app_row(&test, ANNA).await.is_some(), "not before the purge");

    let purged = every_hour(&test.db, now_ms()).await.unwrap();
    assert_eq!(purged.pending_authenticator_apps, 1);
    assert!(app_row(&test, ANNA).await.is_none());
    assert!(app_row(&test, "bob@example.org").await.is_some());
    assert!(app_row(&test, "carla@example.org")
        .await
        .unwrap()
        .1
        .is_some());
    not_started(totp_finish(&test, &anna, &totp_code(&late, now_ms())).await);

    let fresh = secret_of(&totp_start(&test, &anna).await.json());
    let now = a_step_of_its_own(&fresh).await;
    let finish = totp_finish(&test, &anna, &totp_code(&fresh, now)).await;
    assert_eq!(finish.status, StatusCode::CREATED, "{}", finish.text());
    test.drop().await;
}

/// A test of two requests of which one waits for the other: a pool of five, for the
/// transaction that holds them, the two requests, the statement that watches them wait, and
/// one to spare. Every address such a test logs in is its own ([`AuthTest::own_address`]).
async fn race_test() -> Option<AuthTest> {
    AuthTest::with_connections(5, |_| {}, |auth, _| auth).await
}

/// Two confirmations of one setup at once, with the same code: they take the app's row one
/// after the other, so one sets the app up and the other finds it set up (409
/// `totp_exists`). One notice. The test holds the app's row until both wait for it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn of_two_confirmations_at_once_one_sets_the_app_up_and_one_notice_is_written() {
    let Some(test) = race_test().await else {
        return;
    };
    let address = test.own_address("zweimal");
    let cookie = test.login_by_link(&address).await;
    let secret = secret_of(&totp_start(&test, &cookie).await.json());
    let now = a_step_of_its_own(&secret).await;
    let code = totp_code(&secret, now);
    let holder = holding(&test, "SELECT 1 FROM totp_secrets").await;
    let finish = || {
        Call::post("/api/auth/totp_register_finish/", json!({"code": code}))
            .cookie(&cookie)
            .peer(&next_peer())
    };
    let one = sent(&test, finish());
    let other = sent(&test, finish());
    until_lock_waits(&test, 2, "both confirmations").await;
    holder.commit().await.unwrap();
    let mut answers: Vec<(StatusCode, String)> = Vec::new();
    for answer in [one.await.unwrap(), other.await.unwrap()] {
        let code = match answer.status {
            StatusCode::CREATED => String::new(),
            _ => answer.code(),
        };
        answers.push((answer.status, code));
    }
    answers.sort();
    assert_eq!(
        answers,
        [
            (StatusCode::CREATED, String::new()),
            (StatusCode::CONFLICT, "totp_exists".to_string())
        ]
    );
    assert_eq!(notice_kinds(&test).await, ["TotpAdded"]);
    test.drop().await;
}

/// A setup that waits for its code is no second factor anywhere: the link's page names none,
/// the link alone logs in (a code given with it is not looked at, nor its step taken), the
/// account's other sessions stay logins, a change of the factors asks for the link alone, and
/// there is no app to remove.
#[tokio::test]
async fn a_setup_that_waits_for_its_code_is_no_second_factor_anywhere() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let other = test.login_by_link(ANNA).await;
    let cookie = test.login_by_link(ANNA).await;
    let secret = secret_of(&totp_start(&test, &cookie).await.json());
    let user: String = test.scalar("SELECT _id FROM users").await;

    assert_eq!(factors_of(&test, ANNA).await, json!([]));
    assert!(test.db.second_factors_of(&user).await.unwrap().is_empty());
    assert!(
        !test
            .scalar::<bool>(&format!("SELECT has_second_factor('{user}')"))
            .await
    );
    assert_eq!(
        totp_get(&test, &cookie).await.json()["confirmed_at"],
        Value::Null
    );
    let token = test.link_for(ANNA).await;
    let with_code = verify(
        &test,
        &token,
        Some(json!({"totp": totp_code(&secret, now_ms())})),
    )
    .await;
    assert_eq!(with_code.status, StatusCode::OK, "{}", with_code.text());
    assert_eq!(
        test.session(&with_code.session_cookie().unwrap())
            .await
            .unwrap()["second_factor"],
        Value::Null
    );
    assert_eq!(app_row(&test, ANNA).await.unwrap().2, None);
    test.login_by_link(ANNA).await;
    assert!(test.session(&other).await.is_some());
    // A change of the factors: the link of the last 15 minutes is enough.
    let passkey_start = register_start(&test, &cookie).await;
    assert_eq!(
        passkey_start.status,
        StatusCode::OK,
        "{}",
        passkey_start.text()
    );
    let removal = totp_delete(&test, &cookie).await;
    assert_eq!(
        (removal.status, removal.code()),
        (StatusCode::NOT_FOUND, "not_found".to_string())
    );
    assert_eq!(removal.json()["message"], totp_not_found_message());
    assert!(app_row(&test, ANNA).await.is_some());
    test.drop().await;
}

/// Every route of the app that changes something needs a full login of the last 15 minutes
/// (403 `reauth_required` for one older, also when its factor was proven), and a session that
/// proved nothing on an account with a second factor is no login at all (401 `no_session`,
/// its cookie removed), for `GET totp/` too. Nothing changes.
#[tokio::test]
async fn every_route_of_the_app_needs_a_fresh_full_login_and_a_session_that_is_a_login() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let setup = test.login_by_link(ANNA).await;
    let secret = authenticator_app(&test, &setup).await;
    let aged = test.login_by_link_with(ANNA, Factor::Totp(&secret)).await;
    let aged_id = test.session_id(&aged).await;
    test.execute(&format!(
        "UPDATE sessions SET created_at = created_at - {age}, \
         second_factor_at = second_factor_at - {age} WHERE id = {aged_id}",
        age = RECENT_LOGIN_MS + 1
    ))
    .await;
    let unproven = session_without_second_factor(&test, ANNA, "MagicLink", None).await;
    let row_before = app_row(&test, ANNA).await;
    let notices_before = notice_kinds(&test).await;

    let code = totp_code(&secret, now_ms() + STEP_MS);
    // The finish asks it for the time its setup started:
    // `a_setup_is_finished_by_a_login_that_was_fresh_when_it_started`.
    for (what, answer) in [
        ("start", totp_start(&test, &aged).await),
        ("delete", totp_delete(&test, &aged).await),
    ] {
        assert_eq!(
            (answer.status, answer.code()),
            (StatusCode::FORBIDDEN, "reauth_required".to_string()),
            "{what}"
        );
    }
    assert!(test.session(&aged).await.is_some(), "still a login");
    for (what, answer) in [
        ("get", totp_get(&test, &unproven).await),
        ("start", totp_start(&test, &unproven).await),
        ("finish", totp_finish(&test, &unproven, &code).await),
        ("delete", totp_delete(&test, &unproven).await),
    ] {
        assert_eq!(
            (answer.status, answer.code()),
            (StatusCode::UNAUTHORIZED, "no_session".to_string()),
            "{what}"
        );
        assert!(answer.clears_cookie(), "{what}");
    }
    assert_eq!(app_row(&test, ANNA).await, row_before);
    assert_eq!(notice_kinds(&test).await, notices_before);

    // An account without a second factor: the link's time alone counts.
    let bob = test.login_by_link("bob@example.org").await;
    let bob_id = test.session_id(&bob).await;
    test.execute(&format!(
        "UPDATE sessions SET created_at = created_at - {} WHERE id = {bob_id}",
        RECENT_LOGIN_MS + 1
    ))
    .await;
    let answer = totp_start(&test, &bob).await;
    assert_eq!(
        (answer.status, answer.code()),
        (StatusCode::FORBIDDEN, "reauth_required".to_string())
    );
    assert!(app_row(&test, "bob@example.org").await.is_none());
    test.drop().await;
}

/// The session that confirms the app has proven it from then on (a session that proved a
/// passkey keeps saying so); the account's other sessions that proved nothing end at once and
/// are told to their open editors, since the link alone is no login any more. The notice of an
/// app beside a passkey is no first factor's: it waits for the interval.
#[tokio::test]
async fn confirming_the_app_ends_the_sessions_that_proved_nothing() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let other = test.login_by_link(ANNA).await;
    let confirming = test.login_by_link(ANNA).await;
    let mut revocations = test.state.auth.subscribe_revocations();
    authenticator_app(&test, &confirming).await;
    assert!(revoked(&test, &other).await);
    let other_id = test.session_id(&other).await;
    assert_eq!(told(&mut revocations), [Revocation::Session(other_id)]);
    let session = test.session(&confirming).await.unwrap();
    assert_eq!(session["second_factor"], "Totp");

    let bob = "bob@example.org";
    let registering = test.login_by_link(bob).await;
    let mut key = authenticator();
    register(&test, &registering, &mut key, "Handy").await;
    let by_passkey = test
        .login_by_link_with(bob, Factor::Passkey(&mut key))
        .await;
    authenticator_app(&test, &by_passkey).await;
    assert_eq!(
        test.session(&by_passkey).await.unwrap()["second_factor"],
        "Passkey"
    );
    let first: Vec<bool> = sqlx::query_scalar(
        "SELECT n.first_second_factor FROM account_notices n JOIN users u ON u._id = n.user_id \
         WHERE u.email = $1 ORDER BY n.id",
    )
    .bind(bob)
    .fetch_all(&test.db.pool)
    .await
    .unwrap();
    assert_eq!(first, [true, false]);
    test.mails_to(bob, TOTP_ADDED, 0);
    let due = test.notices_when_due(bob, TOTP_ADDED).await;
    assert!(!due.text.contains(FIRST), "{}", due.text);
    assert!(
        due.text.contains("entferne die Authenticator-App"),
        "{}",
        due.text
    );
    test.drop().await;
}

/// Removing the app ends the sessions that proved it, at their login or by confirming it (the
/// cookie of this one goes when it is one of them), and the account's sessions that proved
/// nothing; a session that proved a passkey stays. The login email is told. Once the app was
/// the last factor, the link alone logs in.
#[tokio::test]
async fn removing_the_app_ends_its_sessions_and_those_that_proved_nothing() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let confirming = test.login_by_link(ANNA).await;
    let secret = authenticator_app(&test, &confirming).await;
    let mut key = authenticator();
    register(&test, &confirming, &mut key, "Handy").await;
    let by_code = test.login_by_link_with(ANNA, Factor::Totp(&secret)).await;
    let by_passkey = test
        .login_by_link_with(ANNA, Factor::Passkey(&mut key))
        .await;
    let unproven = session_without_second_factor(&test, ANNA, "MagicLink", None).await;
    let mut revocations = test.state.auth.subscribe_revocations();

    let removal = totp_delete(&test, &by_passkey).await;
    assert_eq!(removal.status, StatusCode::NO_CONTENT, "{}", removal.text());
    assert!(!removal.clears_cookie());
    let mut ended = Vec::new();
    for cookie in [&confirming, &by_code, &unproven] {
        assert!(revoked(&test, cookie).await);
        ended.push(Revocation::Session(test.session_id(cookie).await));
    }
    let mut got = told(&mut revocations);
    got.sort_by_key(|revocation| format!("{revocation:?}"));
    ended.sort_by_key(|revocation| format!("{revocation:?}"));
    assert_eq!(got, ended);
    assert!(test.session(&by_passkey).await.is_some());
    assert!(app_row(&test, ANNA).await.is_none());
    assert_eq!(
        totp_get(&test, &by_passkey).await.json()["confirmed_at"],
        Value::Null
    );
    assert_eq!(factors_of(&test, ANNA).await, json!(["Passkey"]));
    assert_eq!(notice_kinds(&test).await.last().unwrap(), "TotpRemoved");
    // The app was the first factor, the passkey beside it is none.
    let first: Vec<bool> =
        sqlx::query_scalar("SELECT first_second_factor FROM account_notices ORDER BY id LIMIT 2")
            .fetch_all(&test.db.pool)
            .await
            .unwrap();
    assert_eq!(first, [true, false]);
    // With the passkey's notice, which waited for the interval too.
    let mail = test.notices_when_due(ANNA, ACCOUNT_CHANGED).await;
    for line in [
        "Uhr: Passkey „Handy“ hinzugefügt\n",
        "Uhr: Authenticator-App entfernt\n",
    ] {
        assert!(mail.text.contains(line), "{line}: {}", mail.text);
    }

    // The app as the account's only factor, removed by a session that proved it.
    let carla = "carla@example.org";
    let setup = test.login_by_link(carla).await;
    let secret = authenticator_app(&test, &setup).await;
    let by_code = test.login_by_link_with(carla, Factor::Totp(&secret)).await;
    let removal = totp_delete(&test, &by_code).await;
    assert_eq!(removal.status, StatusCode::NO_CONTENT, "{}", removal.text());
    assert!(removal.clears_cookie());
    assert!(test.session(&by_code).await.is_none());
    let mail = test.notices_when_due(carla, TOTP_REMOVED).await;
    assert!(
        mail.text.contains("Uhr die Authenticator-App entfernt."),
        "{}",
        mail.text
    );
    test.login_by_link(carla).await;
    test.drop().await;
}

/// A removal asks under the account's row whether its session is still a login: one that
/// ended while the removal waited for the app's row removes nothing (401 `no_session`). The
/// removal names no id that a thief would have to know, so this check is what stops it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_removal_by_a_session_that_ended_meanwhile_removes_nothing() {
    let Some(test) = race_test().await else {
        return;
    };
    let address = test.own_address("ende");
    let cookie = test.login_by_link(&address).await;
    authenticator_app(&test, &cookie).await;
    let id = test.session_id(&cookie).await;
    let holder = holding(&test, "SELECT 1 FROM totp_secrets").await;
    let removal = sent(
        &test,
        Call::post("/api/auth/totp_delete/", json!({}))
            .cookie(&cookie)
            .peer(&next_peer()),
    );
    until_lock_waits(&test, 1, "the removal").await;
    test.execute(&format!(
        "UPDATE sessions SET revoked_at = {} WHERE id = {id}",
        now_ms()
    ))
    .await;
    holder.commit().await.unwrap();
    let removal = removal.await.unwrap();
    assert_eq!(
        (removal.status, removal.code()),
        (StatusCode::UNAUTHORIZED, "no_session".to_string()),
        "{}",
        removal.text()
    );
    assert!(app_row(&test, &address).await.unwrap().1.is_some());
    assert_eq!(notice_kinds(&test).await, ["TotpAdded"]);
    test.drop().await;
}

/// The app is removed while a passkey is registered, and the account has a session that is no
/// login, which both end: each takes the account's row before that session's, so the
/// registration waits for the removal instead of deadlocking with it. The removal is held at
/// the session's row until the registration waits too.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_removal_and_a_registration_end_the_same_session_without_a_deadlock() {
    let Some(test) = race_test().await else {
        return;
    };
    let address = test.own_address("beide");
    let cookie = test.login_by_link(&address).await;
    let mut key = authenticator();
    register(&test, &cookie, &mut key, "Handy").await;
    authenticator_app(&test, &cookie).await;
    let start = register_start(&test, &cookie).await.json();
    let credential = create(&mut authenticator(), &start["options"]);
    let ceremony = start["ceremony_id"].as_str().unwrap().to_string();
    let no_login = session_without_second_factor(&test, &address, "MagicLink", None).await;
    let no_login_id = test.session_id(&no_login).await;

    let holder = holding(
        &test,
        &format!("SELECT 1 FROM sessions WHERE id = {no_login_id}"),
    )
    .await;
    let removal = sent(
        &test,
        Call::post("/api/auth/totp_delete/", json!({}))
            .cookie(&cookie)
            .peer(&next_peer()),
    );
    until_lock_waits(&test, 1, "the removal").await;
    let finish = Call::post(
        "/api/auth/passkey_register_finish/",
        json!({"ceremony_id": ceremony, "credential": credential, "name": "Laptop"}),
    );
    let registration = sent(&test, finish.cookie(&cookie).peer(&next_peer()));
    until_lock_waits(&test, 2, "the registration").await;
    holder.commit().await.unwrap();

    let removal = removal.await.unwrap();
    assert_eq!(removal.status, StatusCode::NO_CONTENT, "{}", removal.text());
    let registration = registration.await.unwrap();
    assert_eq!(
        registration.status,
        StatusCode::CREATED,
        "{}",
        registration.text()
    );
    assert!(app_row(&test, &address).await.is_none());
    assert!(revoked(&test, &no_login).await);
    assert!(test.session(&cookie).await.is_some());
    test.drop().await;
}

/// A confirmation asks under the account's row whether its session is still a login: one
/// that was ended while the confirmation waited for the app's row ("überall abmelden", or the
/// end of one login from elsewhere) sets nothing up. 401 `no_session`, its cookie removed; the
/// app waits for its code as before, its session proved nothing, no notice.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_confirmation_by_a_session_ended_meanwhile_sets_nothing_up() {
    let Some(test) = race_test().await else {
        return;
    };
    let address = test.own_address("beendet");
    let cookie = test.login_by_link(&address).await;
    let secret = secret_of(&totp_start(&test, &cookie).await.json());
    let now = a_step_of_its_own(&secret).await;
    let id = test.session_id(&cookie).await;
    let holder = holding(&test, "SELECT 1 FROM totp_secrets").await;
    let finish = sent(
        &test,
        Call::post(
            "/api/auth/totp_register_finish/",
            json!({"code": totp_code(&secret, now)}),
        )
        .cookie(&cookie)
        .peer(&next_peer()),
    );
    until_lock_waits(&test, 1, "the confirmation").await;
    test.execute(&format!(
        "UPDATE sessions SET revoked_at = {} WHERE id = {id}",
        now_ms()
    ))
    .await;
    holder.commit().await.unwrap();
    let finish = finish.await.unwrap();
    assert_eq!(
        (finish.status, finish.code()),
        (StatusCode::UNAUTHORIZED, "no_session".to_string()),
        "{}",
        finish.text()
    );
    assert!(finish.clears_cookie());
    let (_, confirmed_at, step) = app_row(&test, &address).await.unwrap();
    assert_eq!((confirmed_at, step), (None, None));
    assert!(notice_kinds(&test).await.is_empty());
    let second_factor: Option<String> = test
        .scalar(&format!(
            "SELECT second_factor::text FROM sessions WHERE id = {id}"
        ))
        .await;
    assert_eq!(second_factor, None);
    test.drop().await;
}

/// The same when another session registers the account's first passkey while the
/// confirmation waits: that ends the confirming session, which proved nothing, and the
/// confirmation sets nothing up. The passkey is the account's first second factor.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_confirmation_behind_the_first_passkey_of_another_session_sets_nothing_up() {
    let Some(test) = race_test().await else {
        return;
    };
    let address = test.own_address("zuvor");
    let confirming = test.login_by_link(&address).await;
    let secret = secret_of(&totp_start(&test, &confirming).await.json());
    let registering = test.login_by_link(&address).await;
    let start = register_start(&test, &registering).await.json();
    let credential = create(&mut authenticator(), &start["options"]);
    let ceremony = start["ceremony_id"].as_str().unwrap().to_string();
    let now = a_step_of_its_own(&secret).await;
    let holder = holding(&test, "SELECT 1 FROM totp_secrets").await;
    let finish = sent(
        &test,
        Call::post(
            "/api/auth/totp_register_finish/",
            json!({"code": totp_code(&secret, now)}),
        )
        .cookie(&confirming)
        .peer(&next_peer()),
    );
    until_lock_waits(&test, 1, "the confirmation").await;
    let registration = test
        .call(
            Call::post(
                "/api/auth/passkey_register_finish/",
                json!({"ceremony_id": ceremony, "credential": credential, "name": "Handy"}),
            )
            .cookie(&registering)
            .peer(&next_peer()),
        )
        .await;
    assert_eq!(
        registration.status,
        StatusCode::CREATED,
        "{}",
        registration.text()
    );
    holder.commit().await.unwrap();
    let finish = finish.await.unwrap();
    assert_eq!(
        (finish.status, finish.code()),
        (StatusCode::UNAUTHORIZED, "no_session".to_string()),
        "{}",
        finish.text()
    );
    assert_eq!(app_row(&test, &address).await.unwrap().1, None);
    let notices: Vec<(String, bool)> =
        sqlx::query_as("SELECT kind::text, first_second_factor FROM account_notices ORDER BY id")
            .fetch_all(&test.db.pool)
            .await
            .unwrap();
    assert_eq!(notices, [("PasskeyAdded".to_string(), true)]);
    test.drop().await;
}

/// A finish asks the session's login to have been a full one of the last 15 minutes when the
/// setup started, as a passkey's registration asks it for its ceremony: a login that turned
/// older since still finishes, and a session that was older already then finishes no setup,
/// also not one another session started (403 `reauth_required`, nothing changes).
#[tokio::test]
async fn a_setup_is_finished_by_a_login_that_was_fresh_when_it_started() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    // A login of 14 minutes when the setup started, 2 minutes ago.
    let cookie = test.login_by_link(ANNA).await;
    let secret = secret_of(&totp_start(&test, &cookie).await.json());
    let id = test.session_id(&cookie).await;
    test.execute(&format!(
        "UPDATE sessions SET created_at = created_at - {} WHERE id = {id}",
        16 * 60_000
    ))
    .await;
    test.execute("UPDATE totp_secrets SET created_at = created_at - 120000")
        .await;
    let now = a_step_of_its_own(&secret).await;
    let finish = totp_finish(&test, &cookie, &totp_code(&secret, now)).await;
    assert_eq!(finish.status, StatusCode::CREATED, "{}", finish.text());

    // A session of 16 minutes when another one started the setup.
    let bob = "bob@example.org";
    let starting = test.login_by_link(bob).await;
    let aged = test.login_by_link(bob).await;
    let aged_id = test.session_id(&aged).await;
    test.execute(&format!(
        "UPDATE sessions SET created_at = created_at - {} WHERE id = {aged_id}",
        RECENT_LOGIN_MS + 60_000
    ))
    .await;
    let secret = secret_of(&totp_start(&test, &starting).await.json());
    let now = a_step_of_its_own(&secret).await;
    let refused = totp_finish(&test, &aged, &totp_code(&secret, now)).await;
    assert_eq!(
        (refused.status, refused.code()),
        (StatusCode::FORBIDDEN, "reauth_required".to_string())
    );
    let (_, confirmed_at, step) = app_row(&test, bob).await.unwrap();
    assert_eq!((confirmed_at, step), (None, None));
    assert_eq!(notice_kinds(&test).await, ["TotpAdded"]);
    test.drop().await;
}

/// A login made after the setup started finishes it: at the setup's time its age is below
/// zero, which is recent. The app is the account's first second factor, and the session that
/// started the setup, which proved nothing, ends with it.
#[tokio::test]
async fn a_login_made_after_the_setup_started_finishes_it() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let starting = test.login_by_link(ANNA).await;
    let secret = secret_of(&totp_start(&test, &starting).await.json());
    test.execute("UPDATE totp_secrets SET created_at = created_at - 60000")
        .await;
    let later = test.login_by_link(ANNA).await;
    let now = a_step_of_its_own(&secret).await;
    let finish = totp_finish(&test, &later, &totp_code(&secret, now)).await;
    assert_eq!(finish.status, StatusCode::CREATED, "{}", finish.text());
    let notices: Vec<(String, bool)> =
        sqlx::query_as("SELECT kind::text, first_second_factor FROM account_notices")
            .fetch_all(&test.db.pool)
            .await
            .unwrap();
    assert_eq!(notices, [("TotpAdded".to_string(), true)]);
    assert!(revoked(&test, &starting).await);
    assert_eq!(test.session(&later).await.unwrap()["second_factor"], "Totp");
    test.drop().await;
}

/// The account's first app is confirmed while a login of the account by the link alone runs.
/// Whichever comes first, no session without a second factor is a login afterwards. Here the
/// login is first: it holds the app's row, which waits for its code, from its first statement,
/// and makes its session; the confirmation, which waited for that row, then ends the session.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_login_by_the_link_alone_that_runs_before_the_first_app_is_ended_by_it() {
    let Some(test) = race_test().await else {
        return;
    };
    let address = test.own_address("vorher");
    let replaced = test.login_by_link(&address).await;
    let confirming = test.login_by_link(&address).await;
    let secret = secret_of(&totp_start(&test, &confirming).await.json());
    let token = test.link_for(&address).await;
    let mut revocations = test.state.auth.subscribe_revocations();
    // The login stops at its last step, ending the session of the cookie it came with.
    let replaced_id = test.session_id(&replaced).await;
    let holder = holding(
        &test,
        &format!("SELECT 1 FROM sessions WHERE id = {replaced_id}"),
    )
    .await;
    let login = sent(
        &test,
        verify_call(&token, None)
            .cookie(&replaced)
            .peer(&next_peer()),
    );
    until_lock_waits(&test, 1, "the login").await;
    let now = a_step_of_its_own(&secret).await;
    let finish = sent(
        &test,
        Call::post(
            "/api/auth/totp_register_finish/",
            json!({"code": totp_code(&secret, now)}),
        )
        .cookie(&confirming)
        .peer(&next_peer()),
    );
    until_lock_waits(&test, 2, "the confirmation").await;
    holder.commit().await.unwrap();

    let login = login.await.unwrap();
    assert_eq!(login.status, StatusCode::OK, "{}", login.text());
    let by_link_alone = login.session_cookie().unwrap();
    let finish = finish.await.unwrap();
    assert_eq!(finish.status, StatusCode::CREATED, "{}", finish.text());
    assert!(test.session(&by_link_alone).await.is_none());
    assert!(test.session(&confirming).await.is_some());
    let told = told(&mut revocations);
    let by_link_alone_id = test.session_id(&by_link_alone).await;
    assert_eq!(told.len(), 2, "{told:?}");
    for ended in [replaced_id, by_link_alone_id] {
        assert!(told.contains(&Revocation::Session(ended)), "{told:?}");
    }
    assert_eq!(
        test.scalar::<i64>("SELECT count(*) FROM sessions WHERE revoked_at IS NULL")
            .await,
        1
    );
    test.drop().await;
}

/// The same with the confirmation first: the login waits for the app's row, reads the app as
/// confirmed once it has the account's row, and is refused for want of a second factor. Its
/// link stays usable, with a code.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_login_by_the_link_alone_that_runs_behind_the_first_app_is_asked_for_it() {
    let Some(test) = race_test().await else {
        return;
    };
    let address = test.own_address("nachher");
    let confirming = test.login_by_link(&address).await;
    let secret = secret_of(&totp_start(&test, &confirming).await.json());
    let token = test.link_for(&address).await;
    // The confirmation stops where it marks its own session: it holds the app's row and the
    // account's, and has confirmed the app, which nobody else sees yet.
    let confirming_id = test.session_id(&confirming).await;
    let holder = holding(
        &test,
        &format!("SELECT 1 FROM sessions WHERE id = {confirming_id}"),
    )
    .await;
    let now = a_step_of_its_own(&secret).await;
    let finish = sent(
        &test,
        Call::post(
            "/api/auth/totp_register_finish/",
            json!({"code": totp_code(&secret, now - STEP_MS)}),
        )
        .cookie(&confirming)
        .peer(&next_peer()),
    );
    until_lock_waits(&test, 1, "the confirmation").await;
    let login = sent(&test, verify_call(&token, None).peer(&next_peer()));
    until_lock_waits(&test, 2, "the login").await;
    holder.commit().await.unwrap();

    let finish = finish.await.unwrap();
    assert_eq!(finish.status, StatusCode::CREATED, "{}", finish.text());
    let login = login.await.unwrap();
    assert_eq!(
        (login.status, login.code()),
        (
            StatusCode::UNAUTHORIZED,
            "second_factor_required".to_string()
        )
    );
    assert!(login.set_cookies().is_empty());
    assert_eq!(test.scalar::<i64>("SELECT count(*) FROM sessions").await, 1);
    let login = verify(
        &test,
        &token,
        Some(json!({"totp": totp_code(&secret, now)})),
    )
    .await;
    assert_eq!(login.status, StatusCode::OK, "{}", login.text());
    test.drop().await;
}

/// The notice of the account's first second factor and that of a block of its codes are not
/// held back by the 10 minutes between two notice mails, and take what waits along; another
/// change waits. A passkey's first notice goes out, its removal right after waits, and the app
/// that is then the account's only factor goes out at once with it, in one mail that says
/// every login needs the second step. The tenth wrong code goes out at once as well, beside a
/// mail of seconds before.
#[tokio::test]
async fn a_first_factor_and_a_block_are_told_at_once_and_other_changes_wait() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let cookie = test.login_by_link(ANNA).await;
    let mut key = authenticator();
    register(&test, &cookie, &mut key, "Handy").await;
    let added = test.mails_to(ANNA, "Neuer Passkey für dein Konto bei Queer Augsburg", 1);
    assert!(added[0].text.contains(FIRST), "{}", added[0].text);
    let id: String = test.scalar("SELECT _id FROM webauthn_credentials").await;
    let removal = test
        .call(
            Call::post("/api/auth/passkey_delete/", json!({"id": id}))
                .cookie(&cookie)
                .peer(&next_peer()),
        )
        .await;
    assert_eq!(removal.status, StatusCode::NO_CONTENT, "{}", removal.text());
    test.mails_to(
        ANNA,
        "Passkey von deinem Konto bei Queer Augsburg entfernt",
        0,
    );
    // The registering session proved the passkey and ended with it: a new link. A mail that
    // is being sent holds the next one back, so the test waits for the first one's mark.
    let cookie = test.login_by_link(ANNA).await;
    test.notice_sends_ended().await;
    let secret = authenticator_app(&test, &cookie).await;
    let mail = test.mails_to(ANNA, ACCOUNT_CHANGED, 1).remove(0);
    for line in [
        "Uhr: Passkey „Handy“ entfernt\n",
        "Uhr: Authenticator-App eingerichtet\n",
        FIRST,
    ] {
        assert!(mail.text.contains(line), "{line}: {}", mail.text);
    }
    test.mails_to(ANNA, TOTP_ADDED, 0);

    // Ten wrong codes over three links: the tenth blocks the codes and is told at once.
    test.notice_sends_ended().await;
    let mails_before = test.mailer.mails().len();
    let mut last = None;
    for (links, failures) in [(1, 5), (1, 4), (1, 1)] {
        for _ in 0..links {
            let token = test.link_for(ANNA).await;
            for _ in 0..failures {
                let code = wrong_code(&secret, now_ms());
                last = Some(verify(&test, &token, Some(json!({"totp": code}))).await);
            }
        }
    }
    let last = last.unwrap();
    assert_eq!(
        (last.status, last.code()),
        (
            StatusCode::UNAUTHORIZED,
            "second_factor_rejected".to_string()
        )
    );
    assert_eq!(
        last.json()["message"],
        backend::auth::error::totp_blocked_message()
    );
    assert_eq!(notice_kinds(&test).await.last().unwrap(), "TotpBlocked");
    let blocked = test.mails_to(ANNA, TOTP_BLOCKED, 1).remove(0);
    for line in [
        "zum 10. Mal innerhalb von 24 Stunden ein falscher Code",
        "Prüfe, ob die Uhr deines Telefons richtig geht.",
        "wende dich an den Vorstand",
    ] {
        assert!(blocked.text.contains(line), "{line}: {}", blocked.text);
    }
    let link_mails = test.link_mails().len();
    assert_eq!(
        test.mailer.mails().len(),
        mails_before + 3 + 1,
        "{link_mails}"
    );
    test.drop().await;
}

/// No answer of the server holds the secret of an Authenticator-App, in any spelling, but the
/// start's: not `GET totp/`, the session, the list of logins, the passkeys, the own user, a
/// link's page, the refused and the accepted codes of the setup and of a login, a second
/// start, the removal, nor the notice mails.
#[tokio::test]
async fn no_answer_but_the_start_holds_the_secret() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let cookie = test.login_by_link(ANNA).await;
    let start = totp_start(&test, &cookie).await;
    let secret = secret_of(&start.json());
    let spellings = [
        secret.base32(),
        secret.base32().to_lowercase(),
        secret
            .as_bytes()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>(),
        secret
            .as_bytes()
            .iter()
            .map(|byte| format!("{byte:02X}"))
            .collect::<String>(),
        secret
            .as_bytes()
            .iter()
            .map(u8::to_string)
            .collect::<Vec<_>>()
            .join(","),
    ];
    assert!(String::from_utf8_lossy(&start.body).contains(&spellings[0]));
    let mut answers = Vec::new();
    let now = a_step_of_its_own(&secret).await;
    answers.push(totp_finish(&test, &cookie, &wrong_code(&secret, now)).await);
    answers.push(totp_finish(&test, &cookie, &totp_code(&secret, now)).await);
    answers.push(totp_start(&test, &cookie).await);
    answers.push(totp_finish(&test, &cookie, &totp_code(&secret, now)).await);
    for path in [
        "/api/auth/totp/",
        "/api/auth/session/",
        "/api/auth/sessions/",
        "/api/auth/passkeys/",
        "/api/get_own_user/",
    ] {
        answers.push(test.call(Call::get(path).cookie(&cookie)).await);
    }
    let token = test.link_for(ANNA).await;
    answers.push(inspect(&test, &token).await);
    answers.push(
        verify(
            &test,
            &token,
            Some(json!({"totp": wrong_code(&secret, now)})),
        )
        .await,
    );
    let login = verify(
        &test,
        &token,
        Some(json!({"totp": totp_code(&secret, now + STEP_MS)})),
    )
    .await;
    let by_code = login.session_cookie().unwrap();
    answers.push(login);
    answers.push(totp_delete(&test, &by_code).await);
    let mut texts: Vec<String> = answers
        .iter()
        .map(|answer| {
            let headers: Vec<String> = answer
                .headers
                .iter()
                .map(|(name, value)| {
                    format!("{name}: {}", String::from_utf8_lossy(value.as_bytes()))
                })
                .collect();
            format!(
                "{}\n{}",
                headers.join("\n"),
                String::from_utf8_lossy(&answer.body)
            )
        })
        .collect();
    test.notice_sends_ended().await;
    for mail in test.mailer.mails() {
        texts.push(format!("{}\n{}\n{}", mail.subject, mail.text, mail.html));
    }
    assert!(texts.len() > 15, "{}", texts.len());
    for text in &texts {
        for spelling in &spellings {
            assert!(!text.contains(spelling.as_str()), "{spelling} in {text}");
        }
    }
    test.drop().await;
}
