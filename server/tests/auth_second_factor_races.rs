//! A login with a second factor where time and other transactions decide: the limit on wrong
//! codes per account over a day (the store's methods, with "now" moved by the test), and what
//! holds when logins, registrations, deletes, the owner's changes and the ending of sessions
//! run at the same time (the real routes and methods, held at a lock by a transaction of the
//! test until the other side waits for it).

#![forbid(unsafe_code)]

use axum::http::StatusCode;
use backend::auth::device::Device;
use backend::auth::ids::PasskeyId;
use backend::auth::store::{
    DeleteProblem, GivenSecondFactor, LinkProblem, LoginEmailChange, LoginEmailChanged,
    LoginRefusal, RegisterProblem,
};
use backend::auth::tokens::new_token;
use backend::auth::totp::{self, Secret};
use backend::auth::{
    now_ms, Revocation, MAGIC_LINK_LIFETIME_MS, SECOND_FACTOR_FAILURES_PER_LINK,
    TOTP_FAILURES_PER_WINDOW, TOTP_FAILURE_WINDOW_MS,
};
use backend::db::DB;
use serde_json::json;
use std::sync::Arc;

mod auth_support;
mod db_support;
mod drop_guard;
use auth_support::passkeys::{authenticator, create, next_peer, register, register_start};
use auth_support::second_factor::{
    account_with_passkey, authenticator_app, given_passkey, passkey_answer, passkey_step,
    session_without_second_factor, totp_code, verify_call, wrong_code, Factor, STEP_MS,
};
use auth_support::store::{
    link, session_of, software_passkey, until_lock_waits, webauthn, MINUTE, T0,
};
use auth_support::{revoke_call, told, Answer, AuthTest, Call};

const ANNA: &str = "anna@example.org";

/// A link to `email` stored at `at`, written as `store_magic_link` writes it, without that
/// method's limits per address and requester: its hash.
async fn link_at(db: &DB, email: &str, at: i64) -> [u8; 32] {
    let token = new_token();
    sqlx::query(
        "INSERT INTO magic_link_tokens (token_hash, email, redirect_to, requester, created_at, \
             expires_at) VALUES ($1, $2, '/ich', $3, $4, $5)",
    )
    .bind(&token.hash[..])
    .bind(email)
    .bind(&[9u8; 32][..])
    .bind(at)
    .bind(at + MAGIC_LINK_LIFETIME_MS)
    .execute(&db.pool)
    .await
    .unwrap();
    token.hash
}

/// The account of `email`, made by a link at [`T0`], with an Authenticator-App whose setup a
/// code confirmed two steps before `T0`: its secret.
async fn account_with_app(db: &DB, email: &str) -> Secret {
    session_of(db, email, T0).await;
    authenticator_app(db, email, T0).await
}

/// A login with the link and the code `code` at `at`: whether it logged in, or why not.
async fn with_code(db: &DB, hash: &[u8; 32], code: &str, at: i64) -> Result<(), LoginRefusal> {
    let given = GivenSecondFactor::Totp(totp::parse_code(code).expect("six digits"));
    db.login_with_magic_link(&webauthn(), hash, Some(&given), Device::default(), None, at)
        .await
        .unwrap()
        .map(|_| ())
}

/// The app's row: the step of its last accepted code, the wrong codes counted, and since
/// when.
async fn app(db: &DB) -> (Option<i64>, i32, Option<i64>) {
    sqlx::query_as("SELECT last_used_step, failures, failures_since FROM totp_secrets")
        .fetch_one(&db.pool)
        .await
        .unwrap()
}

/// The wrong second factors counted on the link, and whether it is void.
async fn link_failures(db: &DB, hash: &[u8; 32]) -> (i32, bool) {
    sqlx::query_as(
        "SELECT second_factor_failures, voided_at IS NOT NULL FROM magic_link_tokens \
         WHERE token_hash = $1",
    )
    .bind(&hash[..])
    .fetch_one(&db.pool)
    .await
    .unwrap()
}

/// What a wrong code gets: counted on its link and on the account's app, and whether it was
/// the one that voided the link or blocked the account's codes.
const fn rejected(link_voided: bool, codes_blocked: bool) -> Result<(), LoginRefusal> {
    Err(LoginRefusal::SecondFactorRejected {
        link_voided,
        codes_blocked,
    })
}
const REJECTED: Result<(), LoginRefusal> = rejected(false, false);
const BLOCKED: Result<(), LoginRefusal> = Err(LoginRefusal::TotpBlocked);

/// Logs every connection of the test's pool in, so that calls released together run together
/// instead of waiting for logins one after the other.
async fn warm(test: &AuthTest) {
    let mut held = Vec::new();
    for _ in 0..test.db.pool.options().get_max_connections() {
        held.push(test.db.pool.acquire().await.unwrap());
    }
}

/// Wrong codes are counted per account over all its links, in the 24 hours that begin with
/// the first of them. A right code does not end the count: only its 24 hours do. The tenth
/// wrong one blocks the account's codes for the rest of those 24 hours, and is told so: a code
/// given then is not looked at, also the right one, and counted nowhere, neither on the
/// account nor on its link. With the 24 hours over, the next wrong code begins a new count and
/// a right one logs in. A wrong code that is the fifth of its link voids the link, and is
/// told that too.
#[tokio::test]
async fn the_tenth_wrong_code_in_a_day_blocks_the_accounts_codes_until_the_day_is_over() {
    assert_eq!(
        (TOTP_FAILURES_PER_WINDOW, SECOND_FACTOR_FAILURES_PER_LINK),
        (10, 5)
    );
    assert_eq!(TOTP_FAILURE_WINDOW_MS, 24 * 60 * MINUTE);
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let db = &test.db;
    let secret = account_with_app(db, ANNA).await;
    let confirmed = T0 / STEP_MS - 2;
    assert_eq!(app(db).await, (Some(confirmed), 0, None));

    // Nine wrong codes a minute apart: five with one link, whose fifth voids it, and four
    // with the next.
    let begun = T0 + MINUTE;
    let first = link_at(db, ANNA, begun).await;
    let second = link_at(db, ANNA, begun).await;
    for failure in 1..=9_i64 {
        let at = begun + (failure - 1) * MINUTE;
        let hash = if failure <= 5 { &first } else { &second };
        assert_eq!(
            with_code(db, hash, &wrong_code(&secret, at), at).await,
            rejected(failure == 5, false),
            "failure {failure}"
        );
        assert_eq!(
            app(db).await,
            (Some(confirmed), failure as i32, Some(begun))
        );
    }
    assert_eq!(link_failures(db, &first).await, (5, true));
    assert_eq!(link_failures(db, &second).await, (4, false));

    // The right code logs in and leaves the count as it is: whoever reads the mailbox does
    // not get ten more guesses with each login of the member.
    let at = begun + 9 * MINUTE;
    assert_eq!(
        with_code(db, &second, &totp_code(&secret, at), at).await,
        Ok(())
    );
    let used_step = Some(at / STEP_MS);
    assert_eq!(app(db).await, (used_step, 9, Some(begun)));

    // So one more wrong code is the tenth, on a link of which it is the first.
    let at = begun + 10 * MINUTE;
    let tenth = link_at(db, ANNA, at).await;
    assert_eq!(
        with_code(db, &tenth, &wrong_code(&secret, at), at).await,
        rejected(false, true)
    );
    assert_eq!(app(db).await, (used_step, 10, Some(begun)));
    assert_eq!(link_failures(db, &tenth).await, (1, false));

    // Blocked: the right code and a wrong one alike, on a fresh link, more often than a link
    // takes wrong codes, up to the last moment of the 24 hours.
    let over = begun + TOTP_FAILURE_WINDOW_MS;
    for at in [begun + 55 * MINUTE, begun + 12 * 60 * MINUTE, over - 1] {
        let hash = link_at(db, ANNA, at).await;
        for _ in 0..6 {
            assert_eq!(
                with_code(db, &hash, &totp_code(&secret, at), at).await,
                BLOCKED
            );
            assert_eq!(
                with_code(db, &hash, &wrong_code(&secret, at), at).await,
                BLOCKED
            );
        }
        assert_eq!(link_failures(db, &hash).await, (0, false), "{at}");
        assert_eq!(app(db).await, (used_step, 10, Some(begun)), "{at}");
    }

    // Over: a wrong code is the first of a new count, and the right one logs in.
    let hash = link_at(db, ANNA, over).await;
    assert_eq!(
        with_code(db, &hash, &wrong_code(&secret, over), over).await,
        REJECTED
    );
    assert_eq!(app(db).await, (used_step, 1, Some(over)));
    assert_eq!(link_failures(db, &hash).await, (1, false));
    assert_eq!(
        with_code(db, &hash, &totp_code(&secret, over), over).await,
        Ok(())
    );
    let used_step = Some(over / STEP_MS);
    assert_eq!(app(db).await, (used_step, 1, Some(over)));

    // Four more with one link and five with the next: the last of them is the fifth of its
    // link and the tenth of the account, and is told both.
    let first = link_at(db, ANNA, over).await;
    let second = link_at(db, ANNA, over + 5 * MINUTE).await;
    for failure in 2..=10_i64 {
        let at = over + failure * MINUTE;
        let hash = if failure <= 5 { &first } else { &second };
        assert_eq!(
            with_code(db, hash, &wrong_code(&secret, at), at).await,
            rejected(failure == 10, failure == 10),
            "failure {failure}"
        );
    }
    assert_eq!(link_failures(db, &first).await, (4, false));
    assert_eq!(link_failures(db, &second).await, (5, true));
    assert_eq!(app(db).await, (used_step, 10, Some(over)));

    // A count that never reached ten ends with its 24 hours too: a wrong code after them is
    // the first again, not the fourth.
    let early = over + TOTP_FAILURE_WINDOW_MS + 10 * MINUTE;
    let hash = link_at(db, ANNA, early).await;
    for failure in 1..=3 {
        let at = early + failure;
        assert_eq!(
            with_code(db, &hash, &wrong_code(&secret, at), at).await,
            REJECTED
        );
    }
    assert_eq!(app(db).await, (used_step, 3, Some(early + 1)));
    let later = early + 1 + TOTP_FAILURE_WINDOW_MS;
    let hash = link_at(db, ANNA, later).await;
    assert_eq!(
        with_code(db, &hash, &wrong_code(&secret, later), later).await,
        REJECTED
    );
    assert_eq!(app(db).await, (used_step, 1, Some(later)));
    test.drop().await;
}

/// Fifty wrong codes with one link at once: five of them are counted and refused as wrong,
/// the fifth voids the link and is told so, and every other one finds it void. None logs in.
/// It holds in every order the fifty run in: the test shows that none of them breaks it.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn of_fifty_wrong_codes_with_one_link_at_once_five_are_counted_and_none_logs_in() {
    let Some(test) = AuthTest::with_connections(8, |_| {}, |auth, _| auth).await else {
        return;
    };
    warm(&test).await;
    let db = test.db.clone();
    let secret = account_with_app(&db, ANNA).await;
    let at = T0 + MINUTE;
    let hash = link_at(&db, ANNA, at).await;
    let wrong = wrong_code(&secret, at);
    let sessions_before: i64 = test.scalar("SELECT count(*) FROM sessions").await;
    let barrier = Arc::new(tokio::sync::Barrier::new(50));
    let tries: Vec<_> = (0..50)
        .map(|_| {
            let (db, barrier, wrong) = (db.clone(), barrier.clone(), wrong.clone());
            tokio::spawn(async move {
                barrier.wait().await;
                with_code(&db, &hash, &wrong, at).await
            })
        })
        .collect();
    let (mut wrong_ones, mut voiding, mut void) = (0, 0, 0);
    for one in tries {
        match one.await.unwrap() {
            REJECTED => wrong_ones += 1,
            Err(LoginRefusal::SecondFactorRejected {
                link_voided: true,
                codes_blocked: false,
            }) => voiding += 1,
            Err(LoginRefusal::Link(LinkProblem::Void)) => void += 1,
            other => panic!("{other:?}"),
        }
    }
    assert_eq!((wrong_ones, voiding, void), (4, 1, 45));
    assert_eq!(link_failures(&db, &hash).await, (5, true));
    assert_eq!(app(&db).await.1, 5);
    assert_eq!(
        test.scalar::<i64>("SELECT count(*) FROM sessions").await,
        sessions_before
    );
    test.drop().await;
}

/// The right code and a wrong one with a link that has four wrong ones counted, at once: the
/// right one logs in and the other finds the link used, or the wrong one voids the link and
/// the right one finds it void. Never a login with a link that is void. Which of the two
/// happens is up to the scheduler, and the test does not steer it: it shows that every round
/// ends as one of them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_right_code_racing_the_last_wrong_one_logs_in_or_finds_the_link_void() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    warm(&test).await;
    let db = test.db.clone();
    let secret = account_with_app(&db, ANNA).await;
    for round in 0..20_i64 {
        // A minute apart: every round has a code of its own. And a count of its own: the
        // wrong codes of twenty rounds would block the account's codes.
        let at = T0 + (round + 1) * MINUTE;
        sqlx::query("UPDATE totp_secrets SET failures = 0, failures_since = NULL")
            .execute(&db.pool)
            .await
            .unwrap();
        let hash = link_at(&db, ANNA, at).await;
        sqlx::query(
            "UPDATE magic_link_tokens SET second_factor_failures = 4 WHERE token_hash = $1",
        )
        .bind(&hash[..])
        .execute(&db.pool)
        .await
        .unwrap();
        let sessions_before: i64 = test.scalar("SELECT count(*) FROM sessions").await;
        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        let mut tries = Vec::new();
        for code in [totp_code(&secret, at), wrong_code(&secret, at)] {
            let (db, barrier) = (db.clone(), barrier.clone());
            tries.push(tokio::spawn(async move {
                barrier.wait().await;
                with_code(&db, &hash, &code, at).await
            }));
        }
        let wrong = tries.pop().unwrap().await.unwrap();
        let right = tries.pop().unwrap().await.unwrap();
        let sessions: i64 = test.scalar("SELECT count(*) FROM sessions").await;
        let (failures, void) = link_failures(&db, &hash).await;
        match (right, wrong) {
            (Ok(()), Err(LoginRefusal::Link(LinkProblem::Used))) => {
                assert_eq!((failures, void, sessions), (4, false, sessions_before + 1));
            }
            (
                Err(LoginRefusal::Link(LinkProblem::Void)),
                Err(LoginRefusal::SecondFactorRejected {
                    link_voided: true,
                    codes_blocked: false,
                }),
            ) => {
                assert_eq!((failures, void, sessions), (5, true, sessions_before));
            }
            other => panic!("round {round}: {other:?}"),
        }
    }
    test.drop().await;
}

/// One right code with two links of the account at once logs in once: the other try finds
/// the code's step used, which is a wrong code. And one after the other, too. Whichever of
/// the two is first, the outcome is the same; the test shows that no order gives two logins.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_code_with_two_links_logs_in_once() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    warm(&test).await;
    let db = test.db.clone();
    let secret = account_with_app(&db, ANNA).await;
    for round in 0..20_i64 {
        let at = T0 + (round + 1) * MINUTE;
        let links = [link_at(&db, ANNA, at).await, link_at(&db, ANNA, at).await];
        let code = totp_code(&secret, at);
        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        let tries: Vec<_> = links
            .iter()
            .map(|hash| {
                let (db, barrier, code, hash) = (db.clone(), barrier.clone(), code.clone(), *hash);
                tokio::spawn(async move {
                    barrier.wait().await;
                    with_code(&db, &hash, &code, at).await
                })
            })
            .collect();
        let mut outcomes = Vec::new();
        for one in tries {
            outcomes.push(one.await.unwrap());
        }
        outcomes.sort_by_key(Result::is_err);
        assert_eq!(outcomes, [Ok(()), REJECTED], "round {round}");
        // The code of the one that came second is counted as a wrong one. Every round has a
        // count of its own: the wrong codes of twenty rounds would block the account's codes.
        let (step, failures, _) = app(&db).await;
        assert_eq!((step, failures), (Some(at / STEP_MS), 1), "round {round}");
        sqlx::query("UPDATE totp_secrets SET failures = 0, failures_since = NULL")
            .execute(&db.pool)
            .await
            .unwrap();
    }
    // One after the other.
    let at = T0 + 30 * MINUTE;
    let code = totp_code(&secret, at);
    let (first, second) = (link_at(&db, ANNA, at).await, link_at(&db, ANNA, at).await);
    assert_eq!(with_code(&db, &first, &code, at).await, Ok(()));
    assert_eq!(with_code(&db, &second, &code, at).await, REJECTED);
    test.drop().await;
}

/// Of two sessions that each bring the account its first passkey, the second was ended by
/// the first: under the account's row it is no login any more, and registers nothing. Nor
/// does it delete the passkey of the first.
#[tokio::test]
async fn a_session_ended_by_the_first_passkey_neither_registers_nor_deletes_one() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let db = &test.db;
    let (first, user, _) = session_of(db, ANNA, T0).await;
    let (second, _, _) = session_of(db, ANNA, T0 + 2 * MINUTE).await;
    let at = T0 + 3 * MINUTE;
    let registered = db
        .register_passkey(&user, first, &software_passkey(), "Erster", at)
        .await
        .unwrap()
        .expect("the first session registers");
    assert_eq!(registered.revoked_sessions, [second.id]);
    assert_eq!(
        db.register_passkey(&user, second, &software_passkey(), "Zweiter", at)
            .await
            .unwrap()
            .err(),
        Some(RegisterProblem::NoLogin)
    );
    let erster = PasskeyId::parse(&registered.info.id).unwrap();
    assert_eq!(
        db.delete_passkey(&user, second, &erster, at).await.unwrap(),
        Err(DeleteProblem::NoLogin)
    );
    // Nor does a session of another account, or one that never was.
    let (others, _, _) = session_of(db, "bob@example.org", T0).await;
    let never = backend::auth::SessionRef { id: 0, ..first };
    for session in [others, never] {
        assert_eq!(
            db.register_passkey(&user, session, &software_passkey(), "Fremd", at)
                .await
                .unwrap()
                .err(),
            Some(RegisterProblem::NoLogin)
        );
        assert_eq!(
            db.delete_passkey(&user, session, &erster, at)
                .await
                .unwrap(),
            Err(DeleteProblem::NoLogin)
        );
    }
    let names: Vec<String> = sqlx::query_scalar("SELECT name FROM webauthn_credentials")
        .fetch_all(&db.pool)
        .await
        .unwrap();
    assert_eq!(names, ["Erster"]);
    // The first goes on registering.
    let again = db
        .register_passkey(&user, first, &software_passkey(), "Dritter", at)
        .await
        .unwrap()
        .expect("the session that proved the first passkey");
    assert!(again.revoked_sessions.is_empty());
    // And deleting: a passkey the account does not have, and then one it has.
    let unknown = PasskeyId::parse("0000000000000000").unwrap();
    assert_eq!(
        db.delete_passkey(&user, first, &unknown, at).await.unwrap(),
        Err(DeleteProblem::NotFound)
    );
    let deleted = db
        .delete_passkey(&user, first, &erster, at)
        .await
        .unwrap()
        .expect("the session that proved it");
    assert_eq!(deleted.name, "Erster");
    test.drop().await;
}

/// A link to an address without an account makes the account. If another account is given
/// that address while the login runs (the owner's change of a login email, which waits for
/// no lock of an address nobody has), the login finds that account instead of making one. Its
/// second factors were asked of nobody: the login is refused and leaves nothing behind. An
/// account without a second factor is logged in.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_login_that_finds_an_account_where_it_looked_for_none_asks_for_its_second_factor() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let db = test.db.clone();
    let (session, with_passkey, _) = session_of(&db, &test.own_address("alt"), T0).await;
    db.register_passkey(&with_passkey, session, &software_passkey(), "Handy", T0)
        .await
        .unwrap()
        .unwrap();
    let (_, without, _) = session_of(&db, &test.own_address("ohne"), T0).await;
    for (account, address, expected) in [
        (
            &with_passkey,
            test.own_address("neu"),
            Some(LoginRefusal::SecondFactorRequired),
        ),
        (&without, test.own_address("frei"), None),
    ] {
        let hash = link(&db, &address, T0 + MINUTE).await;
        let sessions_before: i64 = test.scalar("SELECT count(*) FROM sessions").await;
        let mut change = db.pool.begin().await.unwrap();
        sqlx::query("UPDATE users SET email = $2 WHERE _id = $1")
            .bind(account)
            .bind(address)
            .execute(&mut *change)
            .await
            .unwrap();
        let login = {
            let db = db.clone();
            tokio::spawn(async move {
                db.login_with_magic_link(
                    &webauthn(),
                    &hash,
                    None,
                    Device::default(),
                    None,
                    T0 + 2 * MINUTE,
                )
                .await
                .unwrap()
            })
        };
        // It found no account, and waits to make one with an address that is being given away.
        until_lock_waits(&test, 1, "the login").await;
        change.commit().await.unwrap();
        let login = login.await.unwrap();
        let sessions: i64 = test.scalar("SELECT count(*) FROM sessions").await;
        let (consumed, last_login_at): (bool, Option<i64>) = sqlx::query_as(
            "SELECT (SELECT consumed_at IS NOT NULL FROM magic_link_tokens WHERE token_hash = $1), \
                 (SELECT last_login_at FROM users WHERE _id = $2)",
        )
        .bind(&hash[..])
        .bind(account)
        .fetch_one(&db.pool)
        .await
        .unwrap();
        match expected {
            Some(refusal) => {
                assert_eq!(login.err(), Some(refusal));
                assert_eq!(
                    (sessions, consumed, last_login_at),
                    (sessions_before, false, Some(T0))
                );
            }
            None => {
                let login = login.expect("no second factor to ask for");
                assert_eq!(login.session.user_id, *account);
                assert!(!login.session.created);
                assert_eq!(
                    (sessions, consumed, last_login_at),
                    (sessions_before + 1, true, Some(T0 + 2 * MINUTE))
                );
            }
        }
    }
    assert_eq!(test.scalar::<i64>("SELECT count(*) FROM users").await, 2);
    test.drop().await;
}

/// A request on the test's router, as a task of its own.
fn sent(test: &AuthTest, call: Call) -> tokio::task::JoinHandle<Answer> {
    tokio::spawn(call.send(test.router()))
}

/// A transaction of the test that holds the row `sql` selects, until it is committed.
async fn holding(test: &AuthTest, sql: &str) -> sqlx::Transaction<'static, sqlx::Postgres> {
    let mut holder = test.db.pool.begin().await.unwrap();
    let held = sqlx::query(sqlx::AssertSqlSafe(format!("{sql} FOR UPDATE")))
        .fetch_all(&mut *holder)
        .await
        .unwrap();
    assert_eq!(held.len(), 1, "{sql}");
    holder
}

/// A test of two requests of which one waits for the other: a pool of five, for the
/// transaction that holds them, the two requests, the statement that watches them wait, and
/// one to spare.
///
/// The pools of this file fit a database with Postgres's default of 100 connections (three
/// of them kept for superusers), which is what CI's service has, with every test of the file
/// running at once: nine tests on this pool (45), the fifty wrong codes on eight, and the
/// other five on the usual four (20) are 73 at most.
///
/// Every address such a test logs in is its own ([`AuthTest::own_address`]).
async fn race_test() -> Option<AuthTest> {
    AuthTest::with_connections(5, |_| {}, |auth, _| auth).await
}

/// The first passkey of an account is registered while a login of that account by the link
/// alone runs. Whichever comes first, no session without a second factor is a login
/// afterwards. Here the login is first: it reads the account without a second factor and
/// makes its session, and the registration, which waited for the account's row, then ends
/// that session with the others.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_login_by_the_link_alone_that_runs_before_the_first_passkey_is_ended_by_it() {
    let Some(test) = race_test().await else {
        return;
    };
    let address = test.own_address("vorher");
    let replaced = test.login_by_link(&address).await;
    let registering = test.login_by_link(&address).await;
    let start = register_start(&test, &registering).await.json();
    let credential = create(&mut authenticator(), &start["options"]);
    let ceremony = start["ceremony_id"].as_str().unwrap().to_string();
    let token = test.link_for(&address).await;
    let mut revocations = test.state.auth.subscribe_revocations();

    // The login stops at its last step, ending the session of the cookie it came with: it
    // holds the account's row and has read that the account has no second factor.
    let replaced_id = test.session_id(&replaced).await;
    let holder = holding(
        &test,
        &format!("SELECT 1 FROM sessions WHERE id = {replaced_id}"),
    )
    .await;
    let login = sent(&test, verify_call(&token, None).cookie(&replaced));
    until_lock_waits(&test, 1, "the login").await;
    let finish = Call::post(
        "/api/auth/passkey_register_finish/",
        json!({"ceremony_id": ceremony, "credential": credential, "name": "Handy"}),
    );
    let registration = sent(&test, finish.cookie(&registering).peer(&next_peer()));
    until_lock_waits(&test, 2, "the registration").await;
    holder.commit().await.unwrap();

    let login = login.await.unwrap();
    assert_eq!(login.status, StatusCode::OK, "{}", login.text());
    let by_link_alone = login.session_cookie().unwrap();
    let registration = registration.await.unwrap();
    assert_eq!(
        registration.status,
        StatusCode::CREATED,
        "{}",
        registration.text()
    );
    assert!(test.session(&by_link_alone).await.is_none());
    assert!(test.session(&registering).await.is_some());
    let told = told(&mut revocations);
    // The login told of the session it replaced, the registration of the one it ended.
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

/// The same with the registration first: the login waits for the account's row, reads the
/// passkey once it has it, and is refused for want of a second factor. Its link stays usable.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_login_by_the_link_alone_that_runs_behind_the_first_passkey_is_asked_for_it() {
    let Some(test) = race_test().await else {
        return;
    };
    let address = test.own_address("nachher");
    let registering = test.login_by_link(&address).await;
    let mut key = authenticator();
    let start = register_start(&test, &registering).await.json();
    let credential = create(&mut key, &start["options"]);
    let ceremony = start["ceremony_id"].as_str().unwrap().to_string();
    let token = test.link_for(&address).await;

    // The registration stops where it marks its own session: it holds the account's row and
    // has stored the passkey, which nobody else sees yet.
    let registering_id = test.session_id(&registering).await;
    let holder = holding(
        &test,
        &format!("SELECT 1 FROM sessions WHERE id = {registering_id}"),
    )
    .await;
    let finish = Call::post(
        "/api/auth/passkey_register_finish/",
        json!({"ceremony_id": ceremony, "credential": credential, "name": "Handy"}),
    );
    let registration = sent(&test, finish.cookie(&registering).peer(&next_peer()));
    until_lock_waits(&test, 1, "the registration").await;
    let login = sent(&test, verify_call(&token, None));
    until_lock_waits(&test, 2, "the login").await;
    holder.commit().await.unwrap();

    let registration = registration.await.unwrap();
    assert_eq!(
        registration.status,
        StatusCode::CREATED,
        "{}",
        registration.text()
    );
    let login = login.await.unwrap();
    assert_eq!(
        (login.status, login.code().as_str()),
        (StatusCode::UNAUTHORIZED, "second_factor_required")
    );
    assert!(login.set_cookies().is_empty());
    assert_eq!(test.scalar::<i64>("SELECT count(*) FROM sessions").await, 1);
    // The same link, with the passkey.
    let given = passkey_step(&test, &token, &mut key).await;
    let login = test
        .call(verify_call(&token, Some(given)).peer(&next_peer()))
        .await;
    assert_eq!(login.status, StatusCode::OK, "{}", login.text());
    test.drop().await;
}

/// The row of the account's one link that is not used yet, for [`holding`]. A login with that
/// link waits for it with the account's passkeys and the lock of its address taken, and the
/// account's row not yet.
const THE_OPEN_LINK: &str = "SELECT 1 FROM magic_link_tokens WHERE consumed_at IS NULL";

/// A passkey is deleted while a login proves it: the delete waits for the login (both lock
/// the passkey first), and the session the login made then ends with the passkey and is told
/// to its open editors. It never stays a login without its passkey.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_login_racing_a_passkey_delete_loses_its_session_with_the_passkey() {
    let Some(test) = race_test().await else {
        return;
    };
    let address = test.own_address("loeschen");
    let (setup, mut key, _) = account_with_passkey(&test, &address).await;
    let id: String = test.scalar("SELECT _id FROM webauthn_credentials").await;
    let token = test.link_for(&address).await;
    let given = passkey_step(&test, &token, &mut key).await;
    let holder = holding(&test, "SELECT 1 FROM users").await;
    let login = sent(&test, verify_call(&token, Some(given)));
    until_lock_waits(&test, 1, "the login").await;
    let mut revocations = test.state.auth.subscribe_revocations();
    let delete = Call::post("/api/auth/passkey_delete/", json!({"id": id}));
    let delete = sent(&test, delete.cookie(&setup).peer(&next_peer()));
    until_lock_waits(&test, 2, "the delete").await;
    holder.commit().await.unwrap();

    let login = login.await.unwrap();
    assert_eq!(login.status, StatusCode::OK, "{}", login.text());
    let made = login.session_cookie().unwrap();
    let delete = delete.await.unwrap();
    assert_eq!(delete.status, StatusCode::NO_CONTENT, "{}", delete.text());
    assert!(test.session(&made).await.is_none());
    let made_id = test.session_id(&made).await;
    let (revoked, credential): (bool, Option<String>) =
        sqlx::query_as("SELECT revoked_at IS NOT NULL, credential_id FROM sessions WHERE id = $1")
            .bind(made_id)
            .fetch_one(&test.db.pool)
            .await
            .unwrap();
    assert_eq!((revoked, credential), (true, None));
    let told = told(&mut revocations);
    assert!(told.contains(&Revocation::Session(made_id)), "{told:?}");
    test.drop().await;
}

/// A passkey is deleted while another is registered, and the account has a session that is no
/// login, which both end: each takes the account's row before that session's, so the
/// registration waits for the delete instead of deadlocking with it. The delete is held at
/// the session's row until the registration waits too.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_passkey_delete_and_a_registration_end_the_same_session_without_a_deadlock() {
    let Some(test) = race_test().await else {
        return;
    };
    let address = test.own_address("beide");
    let (setup, _handy, _) = account_with_passkey(&test, &address).await;
    let mut laptop = authenticator();
    register(&test, &setup, &mut laptop, "Laptop").await;
    let handy: String = test
        .scalar("SELECT _id FROM webauthn_credentials WHERE name = 'Handy'")
        .await;
    // A login with the laptop's passkey, which the delete of the other one does not end.
    let cookie = test
        .login_by_link_with(&address, Factor::Passkey(&mut laptop))
        .await;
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
    let delete = Call::post("/api/auth/passkey_delete/", json!({"id": handy}));
    let delete = sent(&test, delete.cookie(&cookie).peer(&next_peer()));
    until_lock_waits(&test, 1, "the delete").await;
    let finish = Call::post(
        "/api/auth/passkey_register_finish/",
        json!({"ceremony_id": ceremony, "credential": credential, "name": "Tablet"}),
    );
    let registration = sent(&test, finish.cookie(&cookie).peer(&next_peer()));
    until_lock_waits(&test, 2, "the registration").await;
    holder.commit().await.unwrap();

    let delete = delete.await.unwrap();
    assert_eq!(delete.status, StatusCode::NO_CONTENT, "{}", delete.text());
    let registration = registration.await.unwrap();
    assert_eq!(
        registration.status,
        StatusCode::CREATED,
        "{}",
        registration.text()
    );
    let names: Vec<String> =
        sqlx::query_scalar("SELECT name FROM webauthn_credentials ORDER BY name")
            .fetch_all(&test.db.pool)
            .await
            .unwrap();
    assert_eq!(names, ["Laptop", "Tablet"]);
    assert!(
        test.scalar::<bool>(&format!(
            "SELECT revoked_at IS NOT NULL FROM sessions WHERE id = {no_login_id}"
        ))
        .await
    );
    assert!(test.session(&cookie).await.is_some());
    test.drop().await;
}

/// "Überall abmelden" runs while the account's first passkey is registered. Both write the
/// account's sessions, the registration in two statements (it marks its own, then ends the
/// others): each takes the account's row first, so the registration waits for the logout
/// instead of deadlocking with it, and then finds its own session ended. The logout is held
/// at a session's row until the registration waits too.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn logging_out_everywhere_and_a_first_passkey_end_the_same_sessions_without_a_deadlock() {
    let Some(test) = race_test().await else {
        return;
    };
    let address = test.own_address("ueberall");
    // Three sessions, their rows in this order: a logout that took no other lock first would
    // take the first, wait for the second, which the test holds, and come to the third, which
    // the registration marks, last.
    let leaving = test.login_by_link(&address).await;
    let held = test.login_by_link(&address).await;
    let registering = test.login_by_link(&address).await;
    let start = register_start(&test, &registering).await.json();
    let credential = create(&mut authenticator(), &start["options"]);
    let ceremony = start["ceremony_id"].as_str().unwrap().to_string();
    let held_id = test.session_id(&held).await;

    let holder = holding(
        &test,
        &format!("SELECT 1 FROM sessions WHERE id = {held_id}"),
    )
    .await;
    let logout = Call::post("/api/auth/logout_all/", json!({}));
    let logout = sent(&test, logout.cookie(&leaving));
    until_lock_waits(&test, 1, "the logout").await;
    let finish = Call::post(
        "/api/auth/passkey_register_finish/",
        json!({"ceremony_id": ceremony, "credential": credential, "name": "Handy"}),
    );
    let registration = sent(&test, finish.cookie(&registering).peer(&next_peer()));
    until_lock_waits(&test, 2, "the registration").await;
    holder.commit().await.unwrap();

    let logout = logout.await.unwrap();
    assert_eq!(logout.status, StatusCode::NO_CONTENT, "{}", logout.text());
    // The registration came second: its session was logged out with the others.
    let registration = registration.await.unwrap();
    assert_eq!(
        (registration.status, registration.code().as_str()),
        (StatusCode::UNAUTHORIZED, "no_session"),
        "{}",
        registration.text()
    );
    assert_eq!(
        test.scalar::<i64>("SELECT count(*) FROM webauthn_credentials")
            .await,
        0
    );
    assert_eq!(
        test.scalar::<i64>("SELECT count(*) FROM sessions WHERE revoked_at IS NULL")
            .await,
        0
    );
    test.drop().await;
}

/// The owner removes an account's passkeys (`change-login-email --remove-passkeys`) while a
/// login proves one of them: both take the passkeys before the address and the account, so
/// the change waits for the login instead of deadlocking with it, and the login's session
/// ends with the passkeys. The login is held at its link, between its locks: it has the
/// passkeys and the address, and not yet the account. A change that took the account first
/// would wait for the passkeys with it, and the login could never finish.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn removing_the_passkeys_waits_for_a_login_that_proves_one_of_them() {
    let Some(test) = race_test().await else {
        return;
    };
    let address = test.own_address("entfernen");
    let (_setup, mut key, _) = account_with_passkey(&test, &address).await;
    let user: String = test.scalar("SELECT _id FROM users").await;
    let token = test.link_for(&address).await;
    let given = passkey_step(&test, &token, &mut key).await;
    let holder = holding(&test, THE_OPEN_LINK).await;
    let login = sent(&test, verify_call(&token, Some(given)));
    until_lock_waits(&test, 1, "the login").await;
    let change = {
        let db = test.db.clone();
        let new_address = test.own_address("neu");
        let change = LoginEmailChange {
            revoke_sessions: false,
            remove_passkeys: true,
        };
        tokio::spawn(async move {
            db.change_login_email(&user, &new_address, change, now_ms())
                .await
        })
    };
    until_lock_waits(&test, 2, "the change").await;
    holder.commit().await.unwrap();

    let login = login.await.unwrap();
    assert_eq!(login.status, StatusCode::OK, "{}", login.text());
    let made = login.session_cookie().unwrap();
    let changed = change.await.unwrap().expect("no deadlock");
    // The session that registered the passkey, and the one the login made with it.
    assert!(
        matches!(
            changed,
            LoginEmailChanged::Changed {
                sessions_revoked: 2,
                passkeys_removed: 1,
                ..
            }
        ),
        "{changed:?}"
    );
    assert!(test.session(&made).await.is_none());
    test.drop().await;
}

/// The start of a link's passkey step and a login with the same link take the link's row
/// before the account's: whichever comes first, the other waits for it and neither is ended
/// as a deadlock. Here the login is first, and the start finds the link used.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_start_behind_a_login_with_the_same_link_waits_and_finds_the_link_used() {
    let Some(test) = race_test().await else {
        return;
    };
    let address = test.own_address("start");
    let (_setup, mut key, _) = account_with_passkey(&test, &address).await;
    let token = test.link_for(&address).await;
    let given = passkey_step(&test, &token, &mut key).await;
    let holder = holding(&test, "SELECT 1 FROM users").await;
    let login = sent(&test, verify_call(&token, Some(given)));
    until_lock_waits(&test, 1, "the login").await;
    let start = Call::post(
        "/api/auth/passkey_second_factor_start/",
        json!({"token": token}),
    );
    let start = sent(&test, start.peer(&next_peer()));
    until_lock_waits(&test, 2, "the start").await;
    holder.commit().await.unwrap();
    let login = login.await.unwrap();
    assert_eq!(login.status, StatusCode::OK, "{}", login.text());
    let start = start.await.unwrap();
    assert_eq!(
        (start.status, start.code().as_str()),
        (StatusCode::GONE, "link_used")
    );
    assert_eq!(
        test.scalar::<i64>("SELECT count(*) FROM webauthn_ceremonies")
            .await,
        0
    );
    test.drop().await;
}

/// And with the start first: it holds the link's row while it stores its ceremony, which
/// waits for the account's row. The login waits for the link, and then finds the ceremony
/// its answer was made for replaced.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_login_behind_a_start_with_the_same_link_waits_and_finds_its_ceremony_replaced() {
    let Some(test) = race_test().await else {
        return;
    };
    let address = test.own_address("ersetzt");
    let (_setup, mut key, _) = account_with_passkey(&test, &address).await;
    let token = test.link_for(&address).await;
    let given = passkey_step(&test, &token, &mut key).await;
    let holder = holding(&test, "SELECT 1 FROM users").await;
    let start = Call::post(
        "/api/auth/passkey_second_factor_start/",
        json!({"token": token}),
    );
    let start = sent(&test, start.peer(&next_peer()));
    until_lock_waits(&test, 1, "the start").await;
    let login = sent(&test, verify_call(&token, Some(given)));
    until_lock_waits(&test, 2, "the login").await;
    holder.commit().await.unwrap();
    let start = start.await.unwrap();
    assert_eq!(start.status, StatusCode::OK, "{}", start.text());
    let login = login.await.unwrap();
    assert_eq!(
        (login.status, login.code().as_str()),
        (StatusCode::BAD_REQUEST, "ceremony_invalid")
    );
    // The new ceremony is the link's, and its answer logs in.
    let start = start.json();
    let credential = passkey_answer(&mut key, &start["options"]);
    let given = given_passkey(start["ceremony_id"].as_str().unwrap(), credential);
    let login = test
        .call(verify_call(&token, Some(given)).peer(&next_peer()))
        .await;
    assert_eq!(login.status, StatusCode::OK, "{}", login.text());
    test.drop().await;
}

/// One login is ended by its id (`POST /api/auth/session_revoke/`) while "überall abmelden"
/// ends every session of the account. The revoke writes one row in one statement and holds
/// nothing while it waits, so the two never wait for each other in a circle: whichever gets
/// the row first, both answer, the revoke with 204 or with the 404 of a session that has
/// ended, and every session of the account is ended.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ending_one_login_while_all_of_them_are_ended_answers_without_an_error() {
    let Some(test) = race_test().await else {
        return;
    };
    let logout_all = |cookie: &str| Call::post("/api/auth/logout_all/", json!({})).cookie(cookie);
    for revoke_first in [true, false] {
        let address = test.own_address(if revoke_first { "zuerst" } else { "danach" });
        let mut cookies = Vec::new();
        for _ in 0..3 {
            let cookie = test.login_by_link(&address).await;
            cookies.push((test.session_id(&cookie).await, cookie));
        }
        let user: String = test
            .scalar(&format!(
                "SELECT user_id FROM sessions WHERE id = {}",
                cookies[0].0
            ))
            .await;
        // "Überall abmelden" writes the account's rows in the order the table holds them in
        // (by a scan of the table or of the index of an account's live sessions, which keeps
        // the rows of one account in that order too), not in the order they were made: a
        // row can take the place an ended one left. The rows by that place: the caller, the
        // target, and last the session that logs out everywhere.
        let in_place: Vec<i64> = sqlx::query_scalar(
            "SELECT id FROM sessions WHERE user_id = $1 AND revoked_at IS NULL ORDER BY ctid",
        )
        .bind(&user)
        .fetch_all(&test.db.pool)
        .await
        .unwrap();
        assert_eq!(in_place.len(), 3, "{address}");
        let cookie_of = |row: i64| {
            cookies
                .iter()
                .find(|(id, _)| *id == row)
                .map(|(_, cookie)| cookie.clone())
                .unwrap()
        };
        let (caller, target, everywhere) = (
            cookie_of(in_place[0]),
            cookie_of(in_place[1]),
            cookie_of(in_place[2]),
        );
        let (target_row, everywhere_row) = (in_place[1], in_place[2]);
        let target_id = test.session_public_id(&target).await;
        let mut revocations = test.state.auth.subscribe_revocations();

        let (revoked, logged_out) = if revoke_first {
            // The revoke waits for its row, and the logout behind it for the same row.
            let holder = holding(
                &test,
                &format!("SELECT 1 FROM sessions WHERE id = {target_row}"),
            )
            .await;
            let revoked = sent(&test, revoke_call(&caller, &target_id));
            until_lock_waits(&test, 1, "the revoke").await;
            let logged_out = sent(&test, logout_all(&everywhere));
            until_lock_waits(&test, 2, "the logout").await;
            holder.commit().await.unwrap();
            (revoked, logged_out)
        } else {
            // The logout has ended the first two sessions and waits for the row of the third;
            // the revoke waits for the row the logout has written.
            let holder = holding(
                &test,
                &format!("SELECT 1 FROM sessions WHERE id = {everywhere_row}"),
            )
            .await;
            let logged_out = sent(&test, logout_all(&everywhere));
            until_lock_waits(&test, 1, "the logout").await;
            let revoked = sent(&test, revoke_call(&caller, &target_id));
            until_lock_waits(&test, 2, "the revoke").await;
            holder.commit().await.unwrap();
            (revoked, logged_out)
        };
        let (revoked, logged_out) = (revoked.await.unwrap(), logged_out.await.unwrap());
        assert_eq!(
            logged_out.status,
            StatusCode::NO_CONTENT,
            "{}",
            logged_out.text()
        );
        let told = told(&mut revocations);
        let everybody = Revocation::User(user.clone());
        if revoke_first {
            // It waited first for the row, and gets it first.
            assert_eq!(revoked.status, StatusCode::NO_CONTENT, "{}", revoked.text());
            assert_eq!(told.len(), 2, "{told:?}");
            assert!(told.contains(&Revocation::Session(target_row)), "{told:?}");
            assert!(told.contains(&everybody), "{told:?}");
        } else {
            // The row it waited for was ended by the logout.
            assert_eq!(revoked.status, StatusCode::NOT_FOUND, "{}", revoked.text());
            assert_eq!(revoked.code(), "session_not_found");
            assert_eq!(told, [everybody]);
        }
        let live: i64 = test
            .scalar(&format!(
                "SELECT count(*) FROM sessions WHERE user_id = '{user}' AND revoked_at IS NULL"
            ))
            .await;
        assert_eq!(live, 0, "{address}");
    }
    test.drop().await;
}
