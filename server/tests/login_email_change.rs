//! The owner gives an account another login email (`DB::change_login_email`, the binary
//! `change-login-email`): the account logs in with the new address only, the old address is
//! told, and on request its sessions end and its second factors go. Against a real Postgres,
//! with the server's router for the logins.

#![forbid(unsafe_code)]

use axum::http::StatusCode;
use backend::auth::housekeeping::every_minute;
use backend::auth::now_ms;
use backend::auth::store::{LoginEmailChange, LoginEmailChanged};
use serde_json::json;
use std::process::Command;

mod auth_support;
mod db_support;
mod drop_guard;
use auth_support::passkeys::{authenticator, register};
use auth_support::second_factor::{
    authenticator_app, session_without_second_factor, totp_start, Factor,
};
use auth_support::store::until_lock_waits;
use auth_support::{AuthTest, Call};

const CHANGED: &str = "Anmelde-E-Mail-Adresse deines Kontos bei Queer Augsburg geändert";
const REMOVED: &str = "Zweiter Schritt der Anmeldung bei Queer Augsburg vom Vorstand entfernt";
/// What the old address is told beside the change when the second factors went with it.
const FACTORS_WENT_TOO: &str = "Dabei hat der Vorstand auch den zweiten Schritt bei der \
                                Anmeldung entfernt, den du für dieses Konto eingerichtet hattest.";

async fn user_of(test: &AuthTest, email: &str) -> String {
    test.scalar(&format!("SELECT _id FROM users WHERE email = '{email}'"))
        .await
}

/// The minute's housekeeping now, once its notice mails went out.
async fn housekeeping(test: &AuthTest) {
    every_minute(&test.db, &test.state.auth, now_ms())
        .await
        .unwrap()
        .finished()
        .await;
}

fn mails_to(test: &AuthTest, to: &str) -> Vec<String> {
    test.mailer
        .mails()
        .into_iter()
        .filter(|mail| mail.to == to)
        .map(|mail| mail.subject)
        .collect()
}

/// The new address, folded, is the login email, unverified until a link to it is opened; a
/// link to the old address that was not used yet works no more; the sessions stay; the old
/// address is told with the next minute's housekeeping, the new one is not. A new link to the
/// old address makes a new, empty account, as the mail to it says.
#[tokio::test]
async fn a_changed_login_email_moves_the_login_and_tells_the_old_address() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let cookie = test.login_by_link("alt@example.org").await;
    let user = user_of(&test, "alt@example.org").await;
    let answer = test
        .call(Call::post(
            "/api/auth/magic_link_request/",
            json!({"email": "alt@example.org", "redirect_to": null}),
        ))
        .await;
    assert_eq!(answer.status, StatusCode::ACCEPTED);
    let unused = test.link_token(2);

    let changed = test
        .db
        .change_login_email(
            &user,
            " Neu@Example.org ",
            LoginEmailChange::default(),
            now_ms(),
        )
        .await
        .unwrap();
    assert_eq!(
        changed,
        LoginEmailChanged::Changed {
            old_email: Some("alt@example.org".to_string()),
            new_email: "neu@example.org".to_string(),
            sessions_revoked: 0,
            passkeys_removed: 0,
            authenticator_app_removed: false,
        }
    );
    let verified: Option<i64> = test
        .scalar(&format!(
            "SELECT email_verified_at FROM users WHERE _id = '{user}'"
        ))
        .await;
    assert_eq!(verified, None);
    let answer = test
        .call(Call::post(
            "/api/auth/magic_link_verify/",
            json!({"token": unused}),
        ))
        .await;
    assert_eq!(
        (answer.status, answer.code()),
        (StatusCode::GONE, "link_expired".to_string())
    );
    assert_eq!(
        test.session(&cookie).await.unwrap()["email"],
        "neu@example.org"
    );

    housekeeping(&test).await;
    assert_eq!(mails_to(&test, "alt@example.org").last().unwrap(), CHANGED);
    assert!(mails_to(&test, "neu@example.org").is_empty());

    // A link to the new address logs in the same account and verifies the address.
    let by_new = test.login_by_link("neu@example.org").await;
    assert_eq!(test.session(&by_new).await.unwrap()["user_id"], user);
    let verified: Option<i64> = test
        .scalar(&format!(
            "SELECT email_verified_at FROM users WHERE _id = '{user}'"
        ))
        .await;
    assert!(verified.is_some());

    // The old address is no dead end: a new link to it logs in, into a new, empty account,
    // which is what its mail says.
    let told = test
        .mailer
        .mails()
        .into_iter()
        .find(|mail| mail.subject == CHANGED)
        .unwrap();
    assert!(
        told.text
            .contains("Ein Anmeldelink an sie würde ein neues, leeres Konto anlegen."),
        "{}",
        told.text
    );
    // Past the wait for another link to the address, which the unused one started.
    test.execute("UPDATE magic_link_tokens SET created_at = created_at - 86400000")
        .await;
    let by_old = test.login_by_link("alt@example.org").await;
    let other = test.session(&by_old).await.unwrap();
    assert_eq!(other["email"], "alt@example.org");
    assert_ne!(other["user_id"], user, "not the account it was changed on");
    let own = test
        .call(Call::get("/api/get_own_user/").cookie(&by_old))
        .await
        .json();
    assert_eq!(own["member"], serde_json::Value::Null, "an empty account");
    assert_eq!(
        test.scalar::<i64>("SELECT count(*) FROM users").await,
        2,
        "a new one"
    );
    test.drop().await;
}

/// The owner changes an address while its member opens a link to it: the change takes the
/// lock of the address before the account, as the login does, so it waits for the login
/// instead of deadlocking with it. The login is held at its link's row, which the test holds:
/// it has the lock of the address and not yet the account. The change then waits for the
/// address; one that took the account first would wait there holding it, and the login could
/// never finish. Released, the login logs into the account, and the change follows.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_change_waits_for_a_link_login_of_the_old_address() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let (old, new) = (test.own_address("umzug"), test.own_address("neu"));
    test.login_by_link(&old).await;
    let user = user_of(&test, &old).await;
    let unused = test.link_for(&old).await;
    let mut holder = test.schema.connection().await;
    let mut held = sqlx::Connection::begin(&mut holder).await.unwrap();
    let links = sqlx::query("SELECT 1 FROM magic_link_tokens WHERE consumed_at IS NULL FOR UPDATE")
        .fetch_all(&mut *held)
        .await
        .unwrap();
    assert_eq!(links.len(), 1);

    let login = tokio::spawn(
        Call::post("/api/auth/magic_link_verify/", json!({"token": unused})).send(test.router()),
    );
    until_lock_waits(&test, 1, "the login").await;
    let change = {
        let (db, user, new) = (test.db.clone(), user.clone(), new.clone());
        tokio::spawn(async move {
            db.change_login_email(&user, &new, LoginEmailChange::default(), now_ms())
                .await
        })
    };
    until_lock_waits(&test, 2, "the change").await;
    held.commit().await.unwrap();

    let answer = login.await.unwrap();
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text());
    let changed = change.await.unwrap().expect("no deadlock");
    assert_eq!(
        changed,
        LoginEmailChanged::Changed {
            old_email: Some(old),
            new_email: new.clone(),
            sessions_revoked: 0,
            passkeys_removed: 0,
            authenticator_app_removed: false,
        }
    );
    // The login came first: into the account, which has the new address now.
    let by_link = test
        .session(&answer.session_cookie().unwrap())
        .await
        .unwrap();
    assert_eq!(
        (&by_link["user_id"], &by_link["email"]),
        (&json!(user), &json!(new))
    );
    assert_eq!(test.scalar::<i64>("SELECT count(*) FROM users").await, 1);
    sqlx::Connection::close(holder).await.unwrap();
    test.drop().await;
}

/// While a change is under way, a request for a link to the address it changes waits for it:
/// both take the address's lock. So no link to the address is stored between the change's
/// taking of its links and of the account, where the change could only take it in the wrong
/// order. The change waits for the account, which the test holds, until the request waits too;
/// the link is then stored after the change, to an address without an account, and is good.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_link_request_for_the_old_address_waits_for_the_change() {
    use backend::auth::store::LinkTarget;
    use backend::auth::tokens::new_token;
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let (old, new) = (test.own_address("umzug"), test.own_address("neu"));
    test.login_by_link(&old).await;
    let user = user_of(&test, &old).await;
    let mut holder = test.schema.connection().await;
    let mut held = sqlx::Connection::begin(&mut holder).await.unwrap();
    sqlx::query("SELECT 1 FROM users WHERE _id = $1 FOR UPDATE")
        .bind(&user)
        .execute(&mut *held)
        .await
        .unwrap();

    let change = {
        let (db, user) = (test.db.clone(), user.clone());
        tokio::spawn(async move {
            db.change_login_email(&user, &new, LoginEmailChange::default(), now_ms())
                .await
        })
    };
    until_lock_waits(&test, 1, "the change").await;
    let token = new_token();
    let requested = now_ms();
    let request = {
        let db = test.db.clone();
        // The address as a member may type it.
        let typed = old.to_uppercase();
        tokio::spawn(async move {
            db.store_magic_link(&typed, "/ich", &token.hash, &[7; 32], requested)
                .await
        })
    };
    until_lock_waits(&test, 2, "the request").await;
    held.commit().await.unwrap();

    let changed = change.await.unwrap().unwrap();
    assert!(
        matches!(changed, LoginEmailChanged::Changed { .. }),
        "{changed:?}"
    );
    let stored = request.await.unwrap().unwrap();
    assert_eq!(
        stored,
        Some(LinkTarget {
            email: old,
            account_exists: false,
        })
    );
    let expires_at: i64 =
        sqlx::query_scalar("SELECT expires_at FROM magic_link_tokens WHERE token_hash = $1")
            .bind(&token.hash[..])
            .fetch_one(&test.db.pool)
            .await
            .unwrap();
    assert!(expires_at > requested, "the change did not expire it");
    sqlx::Connection::close(holder).await.unwrap();
    test.drop().await;
}

/// The same address in another spelling changes nothing; another account's address, or an
/// unknown user, change nothing either.
#[tokio::test]
async fn a_change_to_the_same_or_a_taken_address_or_of_nobody_changes_nothing() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    test.login_by_link("anna@example.org").await;
    test.login_by_link("bob@example.org").await;
    let anna = user_of(&test, "anna@example.org").await;
    let state = || async {
        let rows: Vec<(String, Option<String>, Option<i64>)> =
            sqlx::query_as("SELECT _id, email, email_verified_at FROM users ORDER BY _id")
                .fetch_all(&test.db.pool)
                .await
                .unwrap();
        let notices: i64 = test.scalar("SELECT count(*) FROM account_notices").await;
        (rows, notices)
    };
    let before = state().await;
    let change = |user: String, email: &'static str| {
        let db = test.db.clone();
        async move {
            db.change_login_email(&user, email, LoginEmailChange::default(), now_ms())
                .await
                .unwrap()
        }
    };
    assert_eq!(
        change(anna.clone(), " ANNA@example.org").await,
        LoginEmailChanged::Unchanged
    );
    assert_eq!(
        change(anna.clone(), "Bob@Example.org").await,
        LoginEmailChanged::Taken
    );
    assert_eq!(
        change("nobody".to_string(), "neu@example.org").await,
        LoginEmailChanged::NoSuchUser
    );
    assert_eq!(state().await, before);
    test.drop().await;
}

/// On request the second factors go, the passkeys and the Authenticator-App, and with them
/// the sessions that proved one (the one that registered the passkey, the one of a login that
/// proved it, the one that confirmed the app, the one of a login by code) and those that proved
/// none, which without the factors would be logins again; or every session ends. The board's
/// removal is told to the new address in a mail of its own, and to the old one in the mail of
/// the change: two mails from one minute's housekeeping.
#[tokio::test]
async fn a_change_can_remove_the_second_factors_and_end_the_sessions() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let registering = test.login_by_link("alt@example.org").await;
    let user = user_of(&test, "alt@example.org").await;
    let mut key = authenticator();
    register(&test, &registering, &mut key, "Handy").await;
    let by_passkey = test
        .login_by_link_with("alt@example.org", Factor::Passkey(&mut key))
        .await;
    let confirming = test
        .login_by_link_with("alt@example.org", Factor::Passkey(&mut key))
        .await;
    let secret = authenticator_app(&test, &confirming).await;
    let by_code = test
        .login_by_link_with("alt@example.org", Factor::Totp(&secret))
        .await;
    // A session an older server made with the link alone: no login while a factor is there.
    let unproven = session_without_second_factor(&test, "alt@example.org", "MagicLink", None).await;
    assert!(test.session(&unproven).await.is_none());
    // The notices so far are out of the way: the next one to the login email is due at once.
    test.notice_sends_ended().await;
    test.execute("DELETE FROM account_notices").await;
    let before = test.mailer.mails().len();

    let changed = test
        .db
        .change_login_email(
            &user,
            "neu@example.org",
            LoginEmailChange {
                remove_second_factors: true,
                revoke_sessions: false,
            },
            now_ms(),
        )
        .await
        .unwrap();
    assert_eq!(
        changed,
        LoginEmailChanged::Changed {
            old_email: Some("alt@example.org".to_string()),
            new_email: "neu@example.org".to_string(),
            sessions_revoked: 5,
            passkeys_removed: 1,
            authenticator_app_removed: true,
        }
    );
    for ended in [&registering, &by_passkey, &confirming, &by_code, &unproven] {
        assert!(test.session(ended).await.is_none());
    }
    let left: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM webauthn_credentials), (SELECT count(*) FROM totp_secrets)",
    )
    .fetch_one(&test.db.pool)
    .await
    .unwrap();
    assert_eq!(left, (0, 0));
    let notices: Vec<String> =
        sqlx::query_scalar("SELECT kind::text FROM account_notices ORDER BY id")
            .fetch_all(&test.db.pool)
            .await
            .unwrap();
    assert_eq!(
        notices,
        [
            "SecondFactorsRemoved",
            "SecondFactorsRemoved",
            "LoginEmailChanged"
        ]
    );
    housekeeping(&test).await;
    let mails = test.mailer.mails()[before..].to_vec();
    let mut got: Vec<(String, String)> = mails
        .iter()
        .map(|mail| (mail.to.clone(), mail.subject.clone()))
        .collect();
    got.sort();
    assert_eq!(
        got,
        [
            ("alt@example.org".to_string(), CHANGED.to_string()),
            ("neu@example.org".to_string(), REMOVED.to_string()),
        ]
    );
    let removed = mails.iter().find(|mail| mail.subject == REMOVED).unwrap();
    assert!(
        removed
            .text
            .contains("Uhr den zweiten Schritt bei der Anmeldung entfernt"),
        "{}",
        removed.text
    );
    assert!(removed
        .text
        .contains("Hast du das nicht beim Vorstand beantragt?"));
    let changed = mails.iter().find(|mail| mail.subject == CHANGED).unwrap();
    assert!(changed.text.contains(FACTORS_WENT_TOO), "{}", changed.text);

    // Without a second factor the link alone logs the account in again.
    let by_link = test.login_by_link("neu@example.org").await;
    let changed = test
        .db
        .change_login_email(
            &user,
            "dritte@example.org",
            LoginEmailChange {
                remove_second_factors: false,
                revoke_sessions: true,
            },
            now_ms(),
        )
        .await
        .unwrap();
    assert!(matches!(
        changed,
        LoginEmailChanged::Changed {
            sessions_revoked: 1,
            passkeys_removed: 0,
            authenticator_app_removed: false,
            ..
        }
    ));
    assert!(test.session(&by_link).await.is_none());
    test.drop().await;
}

/// The flag removes an Authenticator-App on an account without passkeys too, and the board's
/// notice is written only when a second factor went, to the new address and to the old one: a
/// setup that waited for its code is removed and is none. The mail names no kind of factor
/// the account never had.
#[tokio::test]
async fn removing_the_second_factors_removes_an_app_alone_and_tells_only_of_factors() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let remove = LoginEmailChange {
        remove_second_factors: true,
        revoke_sessions: false,
    };
    let confirming = test.login_by_link("app@example.org").await;
    authenticator_app(&test, &confirming).await;
    let pending = test.login_by_link("wartet@example.org").await;
    let start = totp_start(&test, &pending).await;
    assert_eq!(start.status, StatusCode::OK, "{}", start.text());
    let app_user = user_of(&test, "app@example.org").await;
    let pending_user = user_of(&test, "wartet@example.org").await;
    test.notice_sends_ended().await;
    test.execute("DELETE FROM account_notices").await;
    for (user, new_email, sessions, removed) in [
        (&app_user, "app-neu@example.org", 1, true),
        (&pending_user, "wartet-neu@example.org", 0, false),
    ] {
        let changed = test
            .db
            .change_login_email(user, new_email, remove, now_ms())
            .await
            .unwrap();
        assert!(
            matches!(
                changed,
                LoginEmailChanged::Changed {
                    sessions_revoked,
                    passkeys_removed: 0,
                    authenticator_app_removed,
                    ..
                } if sessions_revoked == sessions && authenticator_app_removed == removed
            ),
            "{changed:?}"
        );
    }
    assert!(test.session(&confirming).await.is_none());
    assert!(test.session(&pending).await.is_some());
    assert_eq!(
        test.scalar::<i64>("SELECT count(*) FROM totp_secrets")
            .await,
        0
    );
    let removals: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT user_id, to_email FROM account_notices WHERE kind = 'SecondFactorsRemoved' \
         ORDER BY id",
    )
    .fetch_all(&test.db.pool)
    .await
    .unwrap();
    assert_eq!(
        removals,
        [
            (app_user.clone(), None),
            (app_user, Some("app@example.org".to_string()))
        ]
    );
    housekeeping(&test).await;
    let removed = test
        .mailer
        .mails()
        .into_iter()
        .find(|mail| mail.to == "app-neu@example.org" && mail.subject == REMOVED)
        .unwrap();
    assert!(
        removed.text.contains(
            "den zweiten Schritt bei der Anmeldung entfernt, den du für dein Konto bei Queer \
             Augsburg eingerichtet hattest."
        ),
        "{}",
        removed.text
    );
    assert!(!removed.text.contains("Passkey"), "{}", removed.text);
    let old = test
        .mailer
        .mails()
        .into_iter()
        .find(|mail| mail.to == "app@example.org" && mail.subject == CHANGED)
        .unwrap();
    assert!(old.text.contains(FACTORS_WENT_TOO), "{}", old.text);
    let pending_old = test
        .mailer
        .mails()
        .into_iter()
        .find(|mail| mail.to == "wartet@example.org" && mail.subject == CHANGED)
        .unwrap();
    assert!(
        !pending_old.text.contains(FACTORS_WENT_TOO),
        "{}",
        pending_old.text
    );
    test.drop().await;
}

/// The change takes the row of the account's Authenticator-App in its first step, before the
/// address and the account, as a login and the app's confirmation and removal take it: one that
/// holds the app's row and waits for the account's (a confirmation does) finishes first. The
/// test holds the app's row: the change waits for it and holds neither the lock of the address
/// nor the account's row yet.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_change_takes_the_authenticator_apps_row_before_the_account() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let (old, new) = (test.own_address("app"), test.own_address("neu"));
    let confirming = test.login_by_link(&old).await;
    authenticator_app(&test, &confirming).await;
    let user = user_of(&test, &old).await;
    let mut holder = test.schema.connection().await;
    let mut held = sqlx::Connection::begin(&mut holder).await.unwrap();
    sqlx::query("SELECT 1 FROM totp_secrets FOR UPDATE")
        .fetch_one(&mut *held)
        .await
        .unwrap();

    let change = {
        let (db, user) = (test.db.clone(), user.clone());
        let remove = LoginEmailChange {
            remove_second_factors: true,
            revoke_sessions: false,
        };
        tokio::spawn(async move { db.change_login_email(&user, &new, remove, now_ms()).await })
    };
    until_lock_waits(&test, 1, "the change").await;
    let mut other = test.schema.connection().await;
    let mut probe = sqlx::Connection::begin(&mut other).await.unwrap();
    sqlx::query("SELECT 1 FROM users WHERE _id = $1 FOR UPDATE NOWAIT")
        .bind(&user)
        .fetch_one(&mut *probe)
        .await
        .expect("the change waits at the app's row and holds the account's row not yet");
    let address_free: bool = sqlx::query_scalar(
        "SELECT pg_try_advisory_xact_lock(hashtextextended('magic_link:' || $1, 0))",
    )
    .bind(&old)
    .fetch_one(&mut *probe)
    .await
    .unwrap();
    assert!(
        address_free,
        "the change holds the lock of the address not yet"
    );
    probe.rollback().await.unwrap();
    sqlx::Connection::close(other).await.unwrap();
    held.commit().await.unwrap();

    let changed = change.await.unwrap().unwrap();
    assert!(
        matches!(
            changed,
            LoginEmailChanged::Changed {
                authenticator_app_removed: true,
                ..
            }
        ),
        "{changed:?}"
    );
    sqlx::Connection::close(holder).await.unwrap();
    test.drop().await;
}

/// The binary: its outcome as a line and an exit code, and nothing of an id or an address in
/// what it prints.
#[tokio::test]
async fn the_binary_changes_the_address_and_prints_no_id_and_no_address() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    test.execute(
        "INSERT INTO users (_id, email) VALUES ('user-one', 'alt@example.org'), \
         ('user-two', 'bob@example.org')",
    )
    .await;
    let url = test.schema.url().to_string();
    let run = |args: &[&str], with_url: bool| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_change-login-email"));
        command.args(args).env_remove("DATABASE_URL");
        if with_url {
            command.env("DATABASE_URL", &url);
        }
        let output = command.output().unwrap();
        let stdout = String::from_utf8(output.stdout).unwrap();
        let stderr = String::from_utf8(output.stderr).unwrap();
        for secret in ["user-one", "user-two", "nobody", "example.org", "@"] {
            assert!(
                !stdout.contains(secret) && !stderr.contains(secret),
                "{secret} in {stdout:?} {stderr:?}"
            );
        }
        (output.status.code().unwrap(), stdout, stderr)
    };
    let change = ["--user", "user-one", "--email", "Neu@Example.org"];
    assert_eq!(
        run(&change, true),
        (
            0,
            "LOGIN EMAIL CHANGED sessions_revoked=0 passkeys_removed=0 \
             authenticator_app_removed=no old_address_told=yes\n"
                .to_string(),
            String::new()
        )
    );
    let email: String = test
        .scalar("SELECT email FROM users WHERE _id = 'user-one'")
        .await;
    assert_eq!(email, "neu@example.org");
    assert_eq!(
        run(&change, true),
        (
            0,
            "LOGIN EMAIL UNCHANGED (the account has this address already)\n".to_string(),
            String::new()
        )
    );
    assert_eq!(
        run(&["--user", "user-one", "--email", "bob@example.org"], true),
        (
            1,
            "LOGIN EMAIL NOT CHANGED\n".to_string(),
            "another account has this login email: nothing changed\n".to_string()
        )
    );
    assert_eq!(
        run(&["--user", "nobody", "--email", "x@example.org"], true),
        (
            1,
            "LOGIN EMAIL NOT CHANGED\n".to_string(),
            "no user with this id: nothing changed\n".to_string()
        )
    );
    // With the flag on an account with an Authenticator-App: the count of what went, and
    // nothing of the secret.
    test.execute(
        "INSERT INTO totp_secrets (user_id, secret, created_at, confirmed_at, last_used_step) \
         VALUES ('user-one', decode(repeat('5a', 20), 'hex'), 1, 1, 1)",
    )
    .await;
    let (status, stdout, stderr) = run(
        &[
            "--user",
            "user-one",
            "--email",
            "dritte@example.org",
            "--remove-second-factors",
        ],
        true,
    );
    assert_eq!(
        (status, stdout.as_str(), stderr.as_str()),
        (
            0,
            "LOGIN EMAIL CHANGED sessions_revoked=0 passkeys_removed=0 \
             authenticator_app_removed=yes old_address_told=yes\n",
            ""
        )
    );
    // The secret's bytes in hex, and in base32 as the URL of a QR code carries them.
    for secret in ["5A5A", "LJNFUWS2"] {
        assert!(!stdout.to_uppercase().contains(secret), "{stdout}");
    }
    assert_eq!(
        test.scalar::<i64>("SELECT count(*) FROM totp_secrets")
            .await,
        0
    );
    // `--remove-passkeys`, which an image of an older release takes, is refused, with
    // nothing changed.
    assert_eq!(
        run(
            &[
                "--user",
                "user-one",
                "--email",
                "vierte@example.org",
                "--remove-passkeys"
            ],
            true
        )
        .0,
        2
    );
    assert_eq!(run(&change, false).0, 2);
    assert_eq!(run(&["--user", "user-one"], true).0, 2);
    assert_eq!(run(&["--user", "user-one", "--email", "kaputt"], true).0, 2);
    let email: String = test
        .scalar("SELECT email FROM users WHERE _id = 'user-one'")
        .await;
    assert_eq!(email, "dritte@example.org");
    test.drop().await;
}
