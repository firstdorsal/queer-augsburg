//! The owner gives an account another login email (`DB::change_login_email`, the binary
//! `change-login-email`): the account logs in with the new address only, the old address is
//! told, and on request its sessions end and its passkeys go. Against a real Postgres, with the
//! server's router for the logins.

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
use auth_support::passkeys::{assert_with, authenticator, login_finish, login_start, register};
use auth_support::store::until_lock_waits;
use auth_support::{AuthTest, Call};

const CHANGED: &str = "Anmelde-E-Mail-Adresse deines Kontos bei Queer Augsburg geändert";
const REMOVED: &str = "Passkey von deinem Konto bei Queer Augsburg entfernt";

async fn user_of(test: &AuthTest, email: &str) -> String {
    test.scalar(&format!("SELECT _id FROM users WHERE email = '{email}'"))
        .await
}

/// Whether the cookie's session is live, and whose address it has.
async fn session(test: &AuthTest, cookie: &str) -> Option<serde_json::Value> {
    let answer = test
        .call(Call::get("/api/auth/session/").cookie(cookie))
        .await;
    match answer.status {
        StatusCode::OK => Some(answer.json()),
        StatusCode::UNAUTHORIZED => None,
        other => panic!("{other}: {}", answer.text()),
    }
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
        session(&test, &cookie).await.unwrap()["email"],
        "neu@example.org"
    );

    housekeeping(&test).await;
    assert_eq!(mails_to(&test, "alt@example.org").last().unwrap(), CHANGED);
    assert!(mails_to(&test, "neu@example.org").is_empty());

    // A link to the new address logs in the same account and verifies the address.
    let by_new = test.login_by_link("neu@example.org").await;
    assert_eq!(session(&test, &by_new).await.unwrap()["user_id"], user);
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
    let other = session(&test, &by_old).await.unwrap();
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
/// links of the address before the account, as the login does, so it waits for the login
/// instead of deadlocking with it. The login holds its link (a trigger keeps the statement that
/// uses it up waiting for the test) until the change waits too; it then logs into the account,
/// and the change follows.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_change_waits_for_a_link_login_of_the_old_address() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    test.login_by_link("umzug@example.org").await;
    let user = user_of(&test, "umzug@example.org").await;
    let answer = test
        .call(Call::post(
            "/api/auth/magic_link_request/",
            json!({"email": "umzug@example.org", "redirect_to": null}),
        ))
        .await;
    assert_eq!(answer.status, StatusCode::ACCEPTED);
    let unused = test.link_token(2);
    // The statement that uses a link up waits, holding the link's row, for a lock the test
    // holds: one of the test's own, by its schema's name.
    let key: i64 = test
        .scalar(&format!(
            "SELECT hashtextextended('{}', 0)",
            test.schema.name
        ))
        .await;
    let mut holder = test.schema.connection().await;
    sqlx::query("SELECT pg_advisory_lock($1)")
        .bind(key)
        .execute(&mut holder)
        .await
        .unwrap();
    test.execute(&format!(
        "CREATE FUNCTION wait_for_the_test() RETURNS trigger LANGUAGE plpgsql AS \
         $$ BEGIN PERFORM pg_advisory_xact_lock_shared({key}); RETURN NULL; END $$"
    ))
    .await;
    test.execute(
        "CREATE TRIGGER wait_for_the_test AFTER UPDATE OF consumed_at ON magic_link_tokens \
         FOR EACH ROW EXECUTE FUNCTION wait_for_the_test()",
    )
    .await;

    let login = tokio::spawn(
        Call::post("/api/auth/magic_link_verify/", json!({"token": unused})).send(test.router()),
    );
    until_lock_waits(&test, 1, "the login").await;
    let change = {
        let db = test.db.clone();
        let user = user.clone();
        tokio::spawn(async move {
            db.change_login_email(
                &user,
                "neu@example.org",
                LoginEmailChange::default(),
                now_ms(),
            )
            .await
        })
    };
    until_lock_waits(&test, 2, "the change").await;
    sqlx::query("SELECT pg_advisory_unlock($1)")
        .bind(key)
        .execute(&mut holder)
        .await
        .unwrap();

    let answer = login.await.unwrap();
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text());
    let changed = change.await.unwrap().expect("no deadlock");
    assert_eq!(
        changed,
        LoginEmailChanged::Changed {
            old_email: Some("umzug@example.org".to_string()),
            new_email: "neu@example.org".to_string(),
            sessions_revoked: 0,
            passkeys_removed: 0,
        }
    );
    // The login came first: into the account, which has the new address now.
    let by_link = session(&test, &answer.session_cookie().unwrap())
        .await
        .unwrap();
    assert_eq!(
        (&by_link["user_id"], &by_link["email"]),
        (&json!(user), &json!("neu@example.org"))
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
    test.login_by_link("umzug@example.org").await;
    let user = user_of(&test, "umzug@example.org").await;
    let mut holder = test.schema.connection().await;
    let mut held = sqlx::Connection::begin(&mut holder).await.unwrap();
    sqlx::query("SELECT 1 FROM users WHERE _id = $1 FOR UPDATE")
        .bind(&user)
        .execute(&mut *held)
        .await
        .unwrap();

    let change = {
        let db = test.db.clone();
        let user = user.clone();
        tokio::spawn(async move {
            db.change_login_email(
                &user,
                "neu@example.org",
                LoginEmailChange::default(),
                now_ms(),
            )
            .await
        })
    };
    until_lock_waits(&test, 1, "the change").await;
    let token = new_token();
    let requested = now_ms();
    let request = {
        let db = test.db.clone();
        tokio::spawn(async move {
            db.store_magic_link(
                "Umzug@Example.org",
                "/ich",
                &token.hash,
                &[7; 32],
                requested,
            )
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
            email: "umzug@example.org".to_string(),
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

/// On request the passkeys go, and with them the sessions their logins made; or every session
/// ends. The removed passkeys are told to the new address, the change to the old one: two
/// mails from one minute's housekeeping.
#[tokio::test]
async fn a_change_can_remove_the_passkeys_and_end_the_sessions() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let by_link = test.login_by_link("alt@example.org").await;
    let user = user_of(&test, "alt@example.org").await;
    let mut phone = authenticator();
    register(&test, &by_link, &mut phone, "Handy").await;
    let start = login_start(&test, Some("alt@example.org")).await;
    let answer = login_finish(
        &test,
        &start,
        assert_with(&mut phone, &start["options"], None, None),
    )
    .await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text());
    let by_passkey = answer.session_cookie().unwrap();
    // The registration's own notice went out (the link mail and it), and is marked mailed
    // an interval ago, so the next notice to the login email is due at once.
    test.mails(2);
    test.notice_sends_ended().await;
    assert_eq!(
        test.scalar::<i64>("SELECT count(*) FROM account_notices WHERE mailed_at IS NULL")
            .await,
        0,
        "marked mailed"
    );
    test.execute(
        "UPDATE account_notices SET claimed_at = claimed_at - 3600000, \
         mailed_at = mailed_at - 3600000",
    )
    .await;
    let before = test.mailer.mails().len();

    let changed = test
        .db
        .change_login_email(
            &user,
            "neu@example.org",
            LoginEmailChange {
                remove_passkeys: true,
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
            sessions_revoked: 1,
            passkeys_removed: 1,
        }
    );
    assert!(session(&test, &by_passkey).await.is_none());
    assert!(session(&test, &by_link).await.is_some());
    assert_eq!(
        test.scalar::<i64>("SELECT count(*) FROM webauthn_credentials")
            .await,
        0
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

    let changed = test
        .db
        .change_login_email(
            &user,
            "dritte@example.org",
            LoginEmailChange {
                remove_passkeys: false,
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
            ..
        }
    ));
    assert!(session(&test, &by_link).await.is_none());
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
            "LOGIN EMAIL CHANGED sessions_revoked=0 passkeys_removed=0 old_address_told=yes\n"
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
    assert_eq!(run(&change, false).0, 2);
    assert_eq!(run(&["--user", "user-one"], true).0, 2);
    assert_eq!(run(&["--user", "user-one", "--email", "kaputt"], true).0, 2);
    let email: String = test
        .scalar("SELECT email FROM users WHERE _id = 'user-one'")
        .await;
    assert_eq!(email, "neu@example.org");
    test.drop().await;
}
