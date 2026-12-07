//! The login's queries (`auth/store.rs`) against a real Postgres, in a schema per test: what
//! the database must decide (single use under concurrency, the per-address limits, folding,
//! sliding expiry, locks), with "now" moved by the test.

#![forbid(unsafe_code)]

use backend::auth::store::{CeremonyKind, EditorSession, LinkProblem, PasskeyOwner, StoredPasskey};
use backend::auth::tokens::new_token;
use backend::auth::{
    CEREMONY_LIFETIME_MS, DECOY_KEY_NAME, ENDED_SESSION_RETENTION_MS, MAGIC_LINK_LIFETIME_MS,
    SESSION_ABSOLUTE_MS, SESSION_IDLE_MS,
};
use backend::db::DB;
use backend::types::SessionMethod;
use sqlx::Connection;
use std::sync::Arc;
use std::time::Instant;

mod auth_support;
mod db_support;
mod drop_guard;
use auth_support::store::{
    all_at_once, ceremony_left, expired_ceremony, link, notices_of, passkey_id, session_of,
    software_passkey, until_lock_waits, warmed, AT_ONCE, CLIENT_A, CLIENT_B, MINUTE, T0,
};
use auth_support::{eventually, AuthTest, DEADLINE, PASSKEY_ADDED};
use db_support::submitted_member;

fn hash_of(cookie: &str) -> [u8; 32] {
    backend::auth::tokens::parse_token(cookie).unwrap()
}

#[tokio::test]
async fn of_concurrent_uses_of_a_link_exactly_one_wins() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    for round in 0..5 {
        let hash = link(&test.db, &format!("race{round}@example.org"), T0).await;
        let uses = (0..4).map(|_| {
            let db = test.db.clone();
            tokio::spawn(async move { db.login_with_magic_link(&hash, None, T0 + 1).await })
        });
        let mut won = 0;
        let mut used = 0;
        for use_ in uses {
            match use_.await.unwrap().unwrap() {
                Ok(_) => won += 1,
                Err(LinkProblem::Used) => used += 1,
                Err(other) => panic!("{other:?}"),
            }
        }
        assert_eq!((won, used), (1, 3), "round {round}");
    }
    let sessions: i64 = test.scalar("SELECT count(*) FROM sessions").await;
    let users: i64 = test.scalar("SELECT count(*) FROM users").await;
    assert_eq!((sessions, users), (5, 5));
    test.drop().await;
}

/// A pool of `PARALLEL` connections, every one of them open, for the parallel rounds below:
/// a cold pool would open its connections one after the other and line the uses up.
async fn warm(db: &DB) {
    let opened: Vec<_> = (0..PARALLEL)
        .map(|_| {
            let pool = db.pool.clone();
            tokio::spawn(async move {
                sqlx::query("SELECT pg_sleep(0.05)")
                    .execute(&pool)
                    .await
                    .unwrap();
            })
        })
        .collect();
    for opening in opened {
        opening.await.unwrap();
    }
}

const PARALLEL: usize = 8;

/// The race of [`of_concurrent_uses_of_a_link_exactly_one_wins`] where it can be lost: on a
/// runtime with threads, from connections that are open, the uses released at once.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn of_parallel_uses_of_a_link_on_open_connections_exactly_one_wins() {
    let Some(schema) = db_support::TestSchema::new().await else {
        return;
    };
    let db = Arc::new(schema.migrated(PARALLEL as u32).await);
    warm(&db).await;
    for round in 0..20 {
        let hash = link(&db, &format!("race{round}@example.org"), T0).await;
        let barrier = Arc::new(tokio::sync::Barrier::new(PARALLEL));
        let uses: Vec<_> = (0..PARALLEL)
            .map(|_| {
                let (db, barrier) = (db.clone(), barrier.clone());
                tokio::spawn(async move {
                    barrier.wait().await;
                    db.login_with_magic_link(&hash, None, T0 + 1).await
                })
            })
            .collect();
        let (mut won, mut used) = (0, 0);
        for use_ in uses {
            match use_.await.unwrap().unwrap() {
                Ok(_) => won += 1,
                Err(LinkProblem::Used) => used += 1,
                Err(other) => panic!("{other:?}"),
            }
        }
        assert_eq!((won, used), (1, PARALLEL - 1), "round {round}");
    }
    let sessions: i64 = sqlx::query_scalar("SELECT count(*) FROM sessions")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(sessions, 20);
    db.pool.close().await;
    schema.drop().await;
}

/// A ceremony is taken once: of parallel finishes on open connections, exactly one gets it.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn of_parallel_takes_of_a_ceremony_exactly_one_gets_it() {
    let Some(schema) = db_support::TestSchema::new().await else {
        return;
    };
    let db = Arc::new(schema.migrated(PARALLEL as u32).await);
    warm(&db).await;
    for round in 0..20 {
        let id = db
            .store_ceremony(
                CeremonyKind::DiscoverableAuthentication,
                None,
                None,
                &serde_json::json!({"round": round}),
                T0,
            )
            .await
            .unwrap();
        let barrier = Arc::new(tokio::sync::Barrier::new(PARALLEL));
        let takes: Vec<_> = (0..PARALLEL)
            .map(|_| {
                let (db, barrier, id) = (db.clone(), barrier.clone(), id.clone());
                tokio::spawn(async move {
                    barrier.wait().await;
                    db.take_ceremony(&id, None, T0 + 1).await.unwrap()
                })
            })
            .collect();
        let mut taken = Vec::new();
        for take in takes {
            taken.extend(take.await.unwrap());
        }
        assert_eq!(taken.len(), 1, "round {round}");
        assert_eq!(taken[0].state, serde_json::json!({"round": round}));
    }
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM webauthn_ceremonies")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(left, 0);
    db.pool.close().await;
    schema.drop().await;
}

#[tokio::test]
async fn looking_at_a_link_does_not_use_it_and_problems_are_told_apart() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let db = &test.db;
    let hash = link(db, " Anna@Example.ORG ", T0).await;
    for _ in 0..3 {
        let target = db.inspect_magic_link(&hash, T0 + 1).await.unwrap().unwrap();
        assert_eq!(target.email, "anna@example.org");
        assert!(!target.account_exists);
    }
    // The last moment it is valid, and the first it is not.
    let last = T0 + MAGIC_LINK_LIFETIME_MS - 1;
    assert!(db.inspect_magic_link(&hash, last).await.unwrap().is_ok());
    let expired = T0 + MAGIC_LINK_LIFETIME_MS;
    assert_eq!(
        db.inspect_magic_link(&hash, expired).await.unwrap(),
        Err(LinkProblem::Expired)
    );
    assert_eq!(
        db.login_with_magic_link(&hash, None, expired)
            .await
            .unwrap()
            .err(),
        Some(LinkProblem::Expired)
    );
    let login = db
        .login_with_magic_link(&hash, None, last)
        .await
        .unwrap()
        .unwrap();
    assert!(login.session.created);
    assert_eq!(login.redirect_to, "/ich");
    assert_eq!(
        db.inspect_magic_link(&hash, last).await.unwrap(),
        Err(LinkProblem::Used)
    );
    // Used beats expired.
    assert_eq!(
        db.login_with_magic_link(&hash, None, expired)
            .await
            .unwrap()
            .err(),
        Some(LinkProblem::Used)
    );
    let unknown = new_token().hash;
    assert_eq!(
        db.inspect_magic_link(&unknown, T0).await.unwrap(),
        Err(LinkProblem::Invalid)
    );
    assert_eq!(
        db.login_with_magic_link(&unknown, None, T0)
            .await
            .unwrap()
            .err(),
        Some(LinkProblem::Invalid)
    );
    // A new link to the same address now knows the account.
    let again = link(db, "anna@example.org", T0 + 2 * MINUTE).await;
    let target = db
        .inspect_magic_link(&again, T0 + 2 * MINUTE)
        .await
        .unwrap()
        .unwrap();
    assert!(target.account_exists);
    test.drop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 16)]
async fn one_link_per_address_requester_and_minute_and_five_per_hour_also_under_concurrency() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let db = warmed(&test).await;
    let spellings = [
        "anna@example.org",
        "ANNA@example.org",
        " anna@EXAMPLE.org",
        "Anna@Example.Org",
    ];
    let store = |email: &str, requester: [u8; 32], now: i64| {
        let db = db.clone();
        let email = email.to_string();
        async move {
            db.store_magic_link(&email, "/ich", &new_token().hash, &requester, now)
                .await
                .unwrap()
        }
    };
    let mut now = T0;
    for minute in 0..7 {
        let stored: Vec<_> = all_at_once(|i| store(spellings[i % spellings.len()], CLIENT_A, now))
            .await
            .into_iter()
            .flatten()
            .collect();
        let expected = usize::from(minute < 5);
        assert_eq!(stored.len(), expected, "minute {minute}");
        assert!(stored
            .iter()
            .all(|target| target.email == "anna@example.org"));
        now += MINUTE + 1;
    }
    // Another address is not held back.
    assert!(store("bob@example.org", CLIENT_A, now).await.is_some());
    // Nor is another client: A cannot use up the address for B. B has its own cooldown.
    assert!(store("anna@example.org", CLIENT_B, now).await.is_some());
    assert!(store("anna@example.org", CLIENT_B, now + 1).await.is_none());
    // An hour after A's first, one more for A.
    let after_hour = T0 + 60 * MINUTE + 1;
    assert!(store("anna@example.org", CLIENT_A, after_hour)
        .await
        .is_some());
    db.pool.close().await;
    test.drop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 16)]
async fn an_address_gets_at_most_twenty_links_an_hour_over_all_requesters() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let db = warmed(&test).await;
    let store = |email: String, requester: u8, now: i64| {
        let db = db.clone();
        async move {
            db.store_magic_link(&email, "/ich", &new_token().hash, &[requester; 32], now)
                .await
                .unwrap()
                .is_some()
        }
    };
    // Twelve links of the hour stored, then sixteen clients at once: exactly eight more, in
    // every round.
    for round in 0..5 {
        let email = format!("bob{round}@example.org");
        for requester in 0..12u8 {
            assert!(store(email.clone(), requester, T0).await);
        }
        let stored = all_at_once(|i| store(email.clone(), 100 + i as u8, T0 + 1)).await;
        assert_eq!(
            stored.iter().filter(|s| **s).count(),
            8,
            "round {round}: {stored:?}"
        );
    }
    // One after the other: the 21st of the hour is held back, and an hour after the first
    // two, two more.
    for i in 0..25u8 {
        assert_eq!(
            store("anna@example.org".into(), i, T0 + i64::from(i)).await,
            i < 20,
            "{i}"
        );
    }
    let later = T0 + 60 * MINUTE + 1;
    assert!(store("anna@example.org".into(), 101, later).await);
    assert!(store("anna@example.org".into(), 102, later).await);
    assert!(!store("anna@example.org".into(), 103, later).await);
    let rows: i64 = test.scalar("SELECT count(*) FROM magic_link_tokens").await;
    assert_eq!(rows, 5 * 20 + 22);
    db.pool.close().await;
    test.drop().await;
}

/// The stored link says whether the address is an account's login address, which decides whether
/// the server's mail budget may hold its mail back.
#[tokio::test]
async fn a_stored_link_says_whether_its_address_has_an_account() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let db = &test.db;
    session_of(db, "member@example.org", T0).await;
    let stored = |email: &'static str, requester: [u8; 32]| async move {
        db.store_magic_link(email, "/ich", &new_token().hash, &requester, T0 + MINUTE)
            .await
            .unwrap()
            .unwrap()
    };
    assert_eq!(
        stored(" Member@Example.org", CLIENT_B).await,
        backend::auth::store::LinkTarget {
            email: "member@example.org".into(),
            account_exists: true
        }
    );
    assert!(!stored("nobody@example.org", CLIENT_B).await.account_exists);
    // A member's contact address without a login email is no account's (it answers
    // account_needs_board when used).
    db.create_user("m1").await.unwrap();
    assert!(db
        .update_member_data("m1", submitted_member("contact@example.org"))
        .await
        .unwrap());
    assert!(!stored("contact@example.org", CLIENT_B).await.account_exists);
    test.drop().await;
}

/// A member whose account has no login email (import rules 3 to 5) is not split by a link to their
/// contact address: no new account, the link stays unused, and once the board has set the address
/// it logs into the member's account.
#[tokio::test]
async fn a_member_without_login_email_is_not_given_a_second_account() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let db = &test.db;
    // One member alone (rule 3 or 5), two sharing a contact address (rule 4).
    for (user, email) in [
        ("alone", "Alex@Example.org"),
        ("pair-1", "paar@example.org"),
        ("pair-2", " PAAR@example.org"),
    ] {
        db.create_user(user).await.unwrap();
        assert!(db
            .update_member_data(user, submitted_member(email))
            .await
            .unwrap());
    }
    for email in ["alex@example.org", "Paar@Example.org"] {
        let hash = link(db, email, T0).await;
        assert_eq!(
            db.inspect_magic_link(&hash, T0 + 1).await.unwrap(),
            Err(LinkProblem::AccountNeedsBoard),
            "{email}"
        );
        assert_eq!(
            db.login_with_magic_link(&hash, None, T0 + 1)
                .await
                .unwrap()
                .err(),
            Some(LinkProblem::AccountNeedsBoard),
            "{email}"
        );
        assert!(db.dev_login(email, None, T0 + 1).await.unwrap().is_none());
    }
    let counts: (i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM users), (SELECT count(*) FROM sessions), \
         (SELECT count(*) FROM magic_link_tokens WHERE consumed_at IS NOT NULL)",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(counts, (3, 0, 0), "no account, no session, no link used up");
    // The board sets the login email: the same link now logs into the member's account.
    test.execute("UPDATE users SET email = 'alex@example.org' WHERE _id = 'alone'")
        .await;
    let hash = link(db, "alex@example.org", T0 + 2 * MINUTE).await;
    let login = db
        .login_with_magic_link(&hash, None, T0 + 2 * MINUTE)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (login.session.user_id.as_str(), login.session.created),
        ("alone", false)
    );
    // A member whose account has a login email elsewhere does not block their contact
    // address: that is an account of its own (import rule 1, "login differs").
    db.create_user("elsewhere").await.unwrap();
    assert!(db
        .update_member_data("elsewhere", submitted_member("kontakt@example.org"))
        .await
        .unwrap());
    test.execute("UPDATE users SET email = 'login@example.org' WHERE _id = 'elsewhere'")
        .await;
    let (_, user, _) = session_of(db, "kontakt@example.org", T0 + 3 * MINUTE).await;
    assert_ne!(user, "elsewhere");
    test.drop().await;
}

#[tokio::test]
async fn an_address_is_one_account_whatever_its_spelling() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let db = &test.db;
    let first = session_of(db, "  ÄNNE@Example.org", T0).await;
    let second = session_of(db, "änne@example.ORG", T0 + 2 * MINUTE).await;
    let dev = db
        .dev_login("Änne@example.org", None, T0 + 3 * MINUTE)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(first.1, second.1);
    assert_eq!(dev.user_id, first.1);
    assert!(!dev.created);
    let row: (String, Option<i64>, Option<i64>, Option<i64>) =
        sqlx::query_as("SELECT email, email_verified_at, created_at, last_login_at FROM users")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(
        row,
        (
            "änne@example.org".to_string(),
            Some(T0),
            Some(T0),
            Some(T0 + 3 * MINUTE)
        )
    );
    assert_eq!(first.1.len(), 16);
    // "ö" typed as one code point (NFC) and as "o" with a combining diaeresis (NFD): one
    // account, stored composed, its links stored composed too.
    let composed = session_of(db, "J\u{f6}rg@example.org", T0 + 5 * MINUTE).await;
    let decomposed = session_of(db, "jo\u{308}rg@example.org", T0 + 7 * MINUTE).await;
    assert_eq!(composed.1, decomposed.1);
    let spellings: Vec<String> = sqlx::query_scalar(
        "SELECT email FROM users WHERE _id = $1 UNION ALL \
         SELECT DISTINCT email FROM magic_link_tokens WHERE email LIKE 'j%'",
    )
    .bind(&composed.1)
    .fetch_all(&db.pool)
    .await
    .unwrap();
    assert_eq!(
        spellings,
        ["j\u{f6}rg@example.org", "j\u{f6}rg@example.org"]
    );
    // An account with an unverified address (import rule 2) gets it verified by the login.
    test.execute("INSERT INTO users (_id, email) VALUES ('imported', 'imp@example.org')")
        .await;
    let imported = session_of(db, "Imp@Example.org", T0 + 4 * MINUTE).await;
    assert_eq!(imported.1, "imported");
    let verified: Option<i64> = test
        .scalar("SELECT email_verified_at FROM users WHERE _id = 'imported'")
        .await;
    assert_eq!(verified, Some(T0 + 4 * MINUTE));
    test.drop().await;
}

#[tokio::test]
async fn a_session_slides_at_most_once_a_minute_and_never_past_its_end() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let db = &test.db;
    let (session, user, cookie) = session_of(db, "s@example.org", T0).await;
    let hash = hash_of(&cookie);
    let expiries = || async {
        sqlx::query_as::<_, (i64, i64, i64)>(
            "SELECT last_seen_at, idle_expires_at, absolute_expires_at FROM sessions",
        )
        .fetch_one(&db.pool)
        .await
        .unwrap()
    };
    assert_eq!(
        expiries().await,
        (T0, T0 + SESSION_IDLE_MS, T0 + SESSION_ABSOLUTE_MS)
    );
    // Within the minute: found, not written.
    let found = db
        .session_by_token_hash(&hash, T0 + MINUTE - 1)
        .await
        .unwrap();
    assert_eq!(found, Some((session, user.clone())));
    assert_eq!(expiries().await.0, T0);
    // The lookup tells everything the handlers need of the session, so none looks it up
    // again: its login time and method, and its end as of this request.
    let (found, _) = found.unwrap();
    assert_eq!(
        (found.created_at, found.method, found.expires_at),
        (T0, SessionMethod::MagicLink, T0 + SESSION_IDLE_MS)
    );
    // After it: moved on.
    let later = T0 + MINUTE;
    let (moved, _) = db
        .session_by_token_hash(&hash, later)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        expiries().await,
        (later, later + SESSION_IDLE_MS, T0 + SESSION_ABSOLUTE_MS)
    );
    assert_eq!(moved.expires_at, later + SESSION_IDLE_MS);
    assert_eq!((moved.id, moved.created_at), (session.id, T0));
    // Idle for 30 days: gone.
    let idle_end = later + SESSION_IDLE_MS;
    assert!(db
        .session_by_token_hash(&hash, idle_end - 1)
        .await
        .unwrap()
        .is_some());
    let touched = idle_end - 1;
    assert!(db
        .session_by_token_hash(&hash, touched + SESSION_IDLE_MS)
        .await
        .unwrap()
        .is_none());
    // Used every few weeks, it still ends at the absolute expiry.
    let mut now = touched;
    while now + 20 * 24 * 60 * MINUTE < T0 + SESSION_ABSOLUTE_MS {
        now += 20 * 24 * 60 * MINUTE;
        assert!(db
            .session_by_token_hash(&hash, now)
            .await
            .unwrap()
            .is_some());
        let (_, idle, absolute) = expiries().await;
        assert!(idle <= absolute);
    }
    assert_eq!(expiries().await.1, T0 + SESSION_ABSOLUTE_MS);
    let end = T0 + SESSION_ABSOLUTE_MS;
    assert!(db
        .session_by_token_hash(&hash, end - 1)
        .await
        .unwrap()
        .is_some());
    let (last, _) = db
        .session_by_token_hash(&hash, end - 1)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(last.expires_at, end, "never past the absolute end");
    assert!(db
        .session_by_token_hash(&hash, end)
        .await
        .unwrap()
        .is_none());
    test.drop().await;
}

/// Requests of one session that arrive together when its slide is due (a page load sends
/// several) write the session once: each waits for the session's row, and all but the first
/// then see the first's write. A transaction holds the row until every request waits for it,
/// so each of them has read the session before any of them wrote.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn requests_of_one_session_that_arrive_together_write_it_once() {
    const REQUESTS: usize = 6;
    // A connection for each request, and for the test's own statements meanwhile.
    let Some(test) = AuthTest::with_connections(REQUESTS as u32 + 2, |_| {}, |auth, _| auth).await
    else {
        return;
    };
    let db = test.db.clone();
    let (session, _, cookie) = session_of(&db, "s@example.org", T0).await;
    let hash = hash_of(&cookie);
    test.execute("CREATE TABLE session_writes (session_id bigint NOT NULL)")
        .await;
    test.execute(
        "CREATE FUNCTION note_session_write() RETURNS trigger LANGUAGE plpgsql AS \
         $$ BEGIN INSERT INTO session_writes VALUES (NEW.id); RETURN NULL; END $$",
    )
    .await;
    test.execute(
        "CREATE TRIGGER note_session_write AFTER UPDATE ON sessions \
         FOR EACH ROW EXECUTE FUNCTION note_session_write()",
    )
    .await;
    let mut holder = test.schema.connection().await;
    let mut held = holder.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM sessions WHERE id = $1 FOR UPDATE")
        .bind(session.id)
        .execute(&mut *held)
        .await
        .unwrap();
    let later = T0 + MINUTE;
    let requests: Vec<_> = (0..REQUESTS)
        .map(|_| {
            let db = db.clone();
            tokio::spawn(async move { db.session_by_token_hash(&hash, later).await.unwrap() })
        })
        .collect();
    until_lock_waits(&test, REQUESTS as i64, "the requests").await;
    held.commit().await.unwrap();
    let mut ends = Vec::new();
    for request in requests {
        let (found, _) = request.await.unwrap().expect("the session is live");
        assert_eq!(found.id, session.id);
        ends.push(found.expires_at);
    }
    assert_eq!(
        test.scalar::<i64>("SELECT count(*) FROM session_writes")
            .await,
        1,
        "one of {REQUESTS} requests wrote the session"
    );
    let stored: (i64, i64) =
        sqlx::query_as("SELECT last_seen_at, idle_expires_at FROM sessions WHERE id = $1")
            .bind(session.id)
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(stored, (later, later + SESSION_IDLE_MS));
    // The one that moved it answers with the new end, the others with the end they read:
    // none with a later one than the session has.
    ends.sort_unstable();
    let mut expected = vec![T0 + SESSION_IDLE_MS; REQUESTS - 1];
    expected.push(later + SESSION_IDLE_MS);
    assert_eq!(ends, expected);
    holder.close().await.unwrap();
    test.drop().await;
}

#[tokio::test]
async fn revoked_sessions_are_gone_and_logout_all_ends_every_one() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let db = &test.db;
    let (a1, user, cookie1) = session_of(db, "r@example.org", T0).await;
    let (_, _, cookie2) = session_of(db, "r@example.org", T0 + 2 * MINUTE).await;
    let (b, other, cookie_b) = session_of(db, "other@example.org", T0).await;
    let now = T0 + 3 * MINUTE;
    let (found, found_user) = db
        .session_by_token_hash(&hash_of(&cookie1), now)
        .await
        .unwrap()
        .unwrap();
    assert_eq!((found.id, found_user.as_str()), (a1.id, user.as_str()));
    assert_eq!(
        (found.method, found.created_at),
        (SessionMethod::MagicLink, T0)
    );
    assert_eq!(
        db.login_email_of(&user).await.unwrap(),
        Some(Some("r@example.org".to_string()))
    );
    assert_eq!(db.login_email_of("nobody").await.unwrap(), None);
    assert!(db.revoke_session(a1, now).await.unwrap());
    assert!(!db.revoke_session(a1, now).await.unwrap(), "only once");
    assert!(db
        .session_by_token_hash(&hash_of(&cookie1), now)
        .await
        .unwrap()
        .is_none());
    assert!(db
        .session_by_token_hash(&hash_of(&cookie2), now)
        .await
        .unwrap()
        .is_some());
    assert_eq!(db.revoke_user_sessions(&user, now).await.unwrap(), 1);
    assert!(db
        .session_by_token_hash(&hash_of(&cookie2), now)
        .await
        .unwrap()
        .is_none());
    assert!(db
        .session_by_token_hash(&hash_of(&cookie2), now)
        .await
        .unwrap()
        .is_none());
    let (found_b, found_other) = db
        .session_by_token_hash(&hash_of(&cookie_b), now)
        .await
        .unwrap()
        .unwrap();
    assert_eq!((found_b.id, found_other), (b.id, other));
    // A login with the cookie of a live session ends that session.
    let hash = link(db, "other@example.org", now).await;
    let login = db
        .login_with_magic_link(&hash, Some(b), now)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        login.session.replaced.map(|replaced| replaced.id),
        Some(b.id)
    );
    assert!(db
        .session_by_token_hash(&hash_of(&cookie_b), now)
        .await
        .unwrap()
        .is_none());
    test.drop().await;
}

#[tokio::test]
async fn an_editor_session_check_sees_expiry_revocation_and_the_capability() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let db = &test.db;
    let (session, user, _) = session_of(db, "e@example.org", T0).await;
    assert_eq!(
        db.editor_session(session, &user, T0).await.unwrap(),
        EditorSession::NoPermission
    );
    test.execute(&format!(
        "UPDATE users SET capabilities = '{{UpdateDocuments}}' WHERE _id = '{user}'"
    ))
    .await;
    assert_eq!(
        db.editor_session(session, &user, T0).await.unwrap(),
        EditorSession::Live
    );
    // It slides the session as a request does.
    let later = T0 + 10 * MINUTE;
    db.editor_session(session, &user, later).await.unwrap();
    let idle: i64 = test.scalar("SELECT idle_expires_at FROM sessions").await;
    assert_eq!(idle, later + SESSION_IDLE_MS);
    assert_eq!(
        db.editor_session(session, "someone-else", later)
            .await
            .unwrap(),
        EditorSession::Gone
    );
    assert_eq!(
        db.editor_session(session, &user, later + SESSION_IDLE_MS)
            .await
            .unwrap(),
        EditorSession::Gone
    );
    db.revoke_session(session, later).await.unwrap();
    assert_eq!(
        db.editor_session(session, &user, later).await.unwrap(),
        EditorSession::Gone
    );
    test.drop().await;
}

#[tokio::test]
async fn a_ceremony_is_taken_once_by_its_own_kind_of_caller_and_not_after_expiry() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let db = &test.db;
    let (session, user, _) = session_of(db, "c@example.org", T0).await;
    let (other_session, _, _) = session_of(db, "d@example.org", T0).await;
    let state = serde_json::json!({"x": 1});
    let login = db
        .store_ceremony(
            CeremonyKind::DiscoverableAuthentication,
            None,
            None,
            &state,
            T0,
        )
        .await
        .unwrap();
    assert_eq!(login.as_str().len(), 32);
    // A registration take does not take a login ceremony.
    assert!(db
        .take_ceremony(&login, Some(session), T0)
        .await
        .unwrap()
        .is_none());
    let taken = db
        .take_ceremony(&login, None, T0 + 1)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(taken.kind, CeremonyKind::DiscoverableAuthentication);
    assert_eq!(taken.state, state);
    assert!(db
        .take_ceremony(&login, None, T0 + 1)
        .await
        .unwrap()
        .is_none());

    let registration = db
        .store_ceremony(
            CeremonyKind::Registration,
            Some(&user),
            Some(session),
            &state,
            T0,
        )
        .await
        .unwrap();
    assert!(db
        .take_ceremony(&registration, None, T0)
        .await
        .unwrap()
        .is_none());
    assert!(db
        .take_ceremony(&registration, Some(other_session), T0)
        .await
        .unwrap()
        .is_none());
    let taken = db
        .take_ceremony(&registration, Some(session), T0)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(taken.user_id.as_deref(), Some(user.as_str()));

    let expiring = db
        .store_ceremony(CeremonyKind::Authentication, Some(&user), None, &state, T0)
        .await
        .unwrap();
    let end = T0 + CEREMONY_LIFETIME_MS;
    assert!(db
        .take_ceremony(&expiring, None, end)
        .await
        .unwrap()
        .is_none());
    assert!(db
        .take_ceremony(&expiring, None, end - 1)
        .await
        .unwrap()
        .is_some());
    // What no ceremony id can be never reaches the store (a U+0000 would fail the query).
    assert!(backend::auth::ids::CeremonyId::parse("with\0nul").is_none());
    test.drop().await;
}

fn counter_of(passkey: &webauthn_rs::prelude::Passkey) -> u64 {
    serde_json::to_value(passkey).unwrap()["cred"]["counter"]
        .as_u64()
        .unwrap()
}

/// The login reads the stored passkey under a row lock: a login that waits behind another
/// sees the counter the other one wrote, never the one from before.
#[tokio::test]
async fn a_passkey_login_reads_the_credential_under_its_row_lock() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let db = test.db.clone();
    let (_, user, _) = session_of(&db, "p@example.org", T0).await;
    let passkey = software_passkey();
    db.register_passkey(&user, &passkey, "Handy", T0)
        .await
        .unwrap()
        .unwrap();
    let credential_id = passkey.cred_id().clone();

    let mut holder = test.schema.connection().await;
    let mut tx = holder.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM webauthn_credentials FOR UPDATE")
        .execute(&mut *tx)
        .await
        .unwrap();
    let login = {
        let db = db.clone();
        let credential_id = credential_id.clone();
        let user = user.clone();
        tokio::spawn(async move {
            let mut seen = None;
            let session = db
                .login_with_passkey(
                    PasskeyOwner::User(&user),
                    &credential_id,
                    None,
                    T0 + 1,
                    |stored: StoredPasskey| {
                        seen = Some(counter_of(&stored.passkey));
                        Some(stored.passkey)
                    },
                )
                .await
                .unwrap();
            (seen, session)
        })
    };
    // The login waits for the lock.
    let started = Instant::now();
    loop {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity WHERE application_name = $1 \
             AND wait_event_type = 'Lock'",
        )
        .bind(&test.schema.name)
        .fetch_one(&db.pool)
        .await
        .unwrap();
        if waiting == 1 {
            break;
        }
        assert!(started.elapsed() < DEADLINE, "the login never waited");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    sqlx::query(
        "UPDATE webauthn_credentials SET passkey = jsonb_set(passkey, '{cred,counter}', '41')",
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    holder.close().await.unwrap();
    let (seen, session) = login.await.unwrap();
    assert_eq!(seen, Some(41));
    assert!(session.is_some());
    let last_used: Option<i64> = test
        .scalar("SELECT last_used_at FROM webauthn_credentials")
        .await;
    assert_eq!(last_used, Some(T0 + 1));
    // The session of the login records its passkey.
    let passkey_id: String = test.scalar("SELECT _id FROM webauthn_credentials").await;
    let recorded: Option<String> = test
        .scalar("SELECT credential_id FROM sessions WHERE method = 'Passkey'")
        .await;
    assert_eq!(recorded, Some(passkey_id));
    // Refused by `verify`: nothing written, no session.
    let refused = db
        .login_with_passkey(
            PasskeyOwner::User(&user),
            &credential_id,
            None,
            T0 + 2,
            |_| None,
        )
        .await
        .unwrap();
    assert!(refused.is_none());
    assert_eq!(test.scalar::<i64>("SELECT count(*) FROM sessions").await, 2);
    let unknown = db
        .login_with_passkey(PasskeyOwner::User(&user), &[9, 9, 9], None, T0 + 2, |_| {
            panic!("not called")
        })
        .await
        .unwrap();
    assert!(unknown.is_none());
    // A credential id is found only under its owner: by the account, or by its user handle.
    let handle = uuid::Uuid::new_v4();
    test.execute(&format!(
        "UPDATE users SET webauthn_user_id = '{handle}' WHERE _id = '{user}'"
    ))
    .await;
    let (_, other, _) = session_of(&db, "q@example.org", T0).await;
    for owner in [
        PasskeyOwner::User(&other),
        PasskeyOwner::Handle(uuid::Uuid::new_v4()),
        PasskeyOwner::Nobody,
    ] {
        let found = db
            .login_with_passkey(owner, &credential_id, None, T0 + 2, |_| {
                panic!("{owner:?} found another user's passkey")
            })
            .await
            .unwrap();
        assert!(found.is_none());
    }
    let mut called = false;
    db.login_with_passkey(
        PasskeyOwner::Handle(handle),
        &credential_id,
        None,
        T0 + 2,
        |stored| {
            called = stored.user_id == user;
            None
        },
    )
    .await
    .unwrap();
    assert!(called, "the owner's handle finds it");
    test.drop().await;
}

/// A passkey login of `user` that holds the credential's row lock inside `verify` until the
/// returned sender sends, once the returned receiver said it is there; its session.
fn login_held_in_verify(
    db: &Arc<DB>,
    user: &str,
    credential_id: &[u8],
    now: i64,
) -> (
    std::sync::mpsc::Sender<()>,
    tokio::sync::oneshot::Receiver<()>,
    tokio::task::JoinHandle<backend::auth::store::NewSession>,
) {
    let (release, released) = std::sync::mpsc::channel::<()>();
    let (entered, in_verify) = tokio::sync::oneshot::channel();
    let db = db.clone();
    let user = user.to_string();
    let credential_id = credential_id.to_vec();
    let login = tokio::spawn(async move {
        db.login_with_passkey(
            PasskeyOwner::User(&user),
            &credential_id,
            None,
            now,
            move |stored: StoredPasskey| {
                entered.send(()).unwrap();
                // Blocks this worker thread; the test runs on several.
                released.recv().unwrap();
                Some(stored.passkey)
            },
        )
        .await
        .unwrap()
        .expect("the login succeeds")
    });
    (release, in_verify, login)
}

/// A passkey deleted while a login with it verifies: the delete waits for the login, and the
/// session the login made then ends with the passkey and is named among the revoked ones (so
/// open editors of it are closed). It never stays live without its passkey.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_login_racing_a_passkey_delete_loses_its_session_with_the_passkey() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let db = test.db.clone();
    let (_, user, _) = session_of(&db, "p@example.org", T0).await;
    let passkey = software_passkey();
    let info = db
        .register_passkey(&user, &passkey, "Handy", T0)
        .await
        .unwrap()
        .unwrap();
    let id = backend::auth::ids::PasskeyId::parse(&info.id).unwrap();

    let (release, in_verify, login) = login_held_in_verify(&db, &user, passkey.cred_id(), T0 + 1);
    in_verify.await.unwrap();
    let delete = {
        let db = db.clone();
        let user = user.clone();
        tokio::spawn(async move { db.delete_passkey(&user, &id, T0 + 2).await.unwrap() })
    };
    until_lock_waits(&test, 1, "the delete").await;
    release.send(()).unwrap();
    let session = login.await.unwrap().session;
    let deleted = delete.await.unwrap().expect("the passkey was there");
    assert_eq!(deleted.revoked_sessions, [session.id]);
    let (revoked_at, credential_id): (Option<i64>, Option<String>) =
        sqlx::query_as("SELECT revoked_at, credential_id FROM sessions WHERE id = $1")
            .bind(session.id)
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!((revoked_at, credential_id), (Some(T0 + 2), None));
    test.drop().await;
}

/// The owner removes an account's passkeys (`change-login-email --remove-passkeys`) while a
/// login with one of them verifies: both lock the passkey before the account, so the change
/// waits for the login instead of deadlocking with it, and the login's session ends with the
/// passkeys.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn removing_the_passkeys_waits_for_a_login_with_one_of_them() {
    use backend::auth::store::{LoginEmailChange, LoginEmailChanged};
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let db = test.db.clone();
    let (_, user, _) = session_of(&db, "p@example.org", T0).await;
    let passkey = software_passkey();
    db.register_passkey(&user, &passkey, "Handy", T0)
        .await
        .unwrap()
        .unwrap();

    let (release, in_verify, login) = login_held_in_verify(&db, &user, passkey.cred_id(), T0 + 1);
    in_verify.await.unwrap();
    let change = {
        let db = db.clone();
        let user = user.clone();
        tokio::spawn(async move {
            db.change_login_email(
                &user,
                "neu@example.org",
                LoginEmailChange {
                    revoke_sessions: false,
                    remove_passkeys: true,
                },
                T0 + 2,
            )
            .await
        })
    };
    until_lock_waits(&test, 1, "the change").await;
    release.send(()).unwrap();
    let session = login.await.unwrap().session;
    let changed = change.await.unwrap().expect("no deadlock");
    assert!(
        matches!(
            changed,
            LoginEmailChanged::Changed {
                sessions_revoked: 1,
                passkeys_removed: 1,
                ..
            }
        ),
        "{changed:?}"
    );
    let revoked_at: Option<i64> =
        sqlx::query_scalar("SELECT revoked_at FROM sessions WHERE id = $1")
            .bind(session.id)
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(revoked_at, Some(T0 + 2));
    test.drop().await;
}

#[tokio::test]
async fn the_purge_removes_exactly_what_has_ended_long_enough() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let db = &test.db;
    let now = T0 + 200 * 24 * 60 * MINUTE;
    let keep = ENDED_SESSION_RETENTION_MS;
    test.execute("INSERT INTO users (_id, email) VALUES ('u', 'u@example.org')")
        .await;
    // (idle end, absolute end, revoked at, removed)
    let cases = [
        (now + 1, now + 2, None, false),
        (now - keep, now + 1, None, false),
        (now - keep - 1, now + 1, None, true),
        (now - keep - 2, now - keep - 1, None, true),
        (now + 1, now + 2, Some(now - keep), false),
        (now + 1, now + 2, Some(now - keep - 1), true),
    ];
    for (idle, absolute, revoked, _) in cases {
        sqlx::query(
            "INSERT INTO sessions (token_hash, user_id, method, created_at, last_seen_at, \
             idle_expires_at, absolute_expires_at, revoked_at) \
             VALUES ($1, 'u', 'Passkey', 0, 0, $2, $3, $4)",
        )
        .bind(new_token().hash.to_vec())
        .bind(idle.min(absolute))
        .bind(absolute)
        .bind(revoked)
        .execute(&db.pool)
        .await
        .unwrap();
    }
    let day = 24 * 60 * MINUTE;
    for created in [now - day - 1, now - day, now - MINUTE] {
        sqlx::query(
            "INSERT INTO magic_link_tokens (token_hash, email, redirect_to, requester, created_at, \
             expires_at) VALUES ($1, 'u@example.org', '/ich', $3, $2, $2 + 600000)",
        )
        .bind(new_token().hash.to_vec())
        .bind(created)
        .bind(CLIENT_A.to_vec())
        .execute(&db.pool)
        .await
        .unwrap();
    }
    // Passkey notices: mailed more than a day ago go, mailed later or still waiting stay.
    for mailed in [Some(now - day - 1), Some(now - day), None] {
        sqlx::query(
            "INSERT INTO account_notices (user_id, kind, detail, changed_at, claimed_at, \
             mailed_at) VALUES ('u', 'PasskeyAdded', 'n', 0, $1, $1)",
        )
        .bind(mailed)
        .execute(&db.pool)
        .await
        .unwrap();
    }
    for expires in [now - 1, now, now + 1] {
        db.store_ceremony(
            CeremonyKind::DiscoverableAuthentication,
            None,
            None,
            &serde_json::json!({}),
            expires - CEREMONY_LIFETIME_MS,
        )
        .await
        .unwrap();
    }
    let purged = db.purge_auth(now).await.unwrap();
    let removed_sessions = cases.iter().filter(|c| c.3).count() as u64;
    assert_eq!(
        (purged.sessions, purged.magic_links, purged.notices),
        (removed_sessions, 1, 1)
    );
    let left: i64 = test.scalar("SELECT count(*) FROM sessions").await;
    assert_eq!(left as usize, cases.len() - removed_sessions as usize);
    assert_eq!(db.purge_auth(now).await.unwrap().sessions, 0);
    // The hour leaves the ceremonies to the minute's purge.
    assert_eq!(db.purge_ceremonies(now).await.unwrap(), 2);
    test.drop().await;
}

/// An email-first start for an account with 20 passkeys stores ~3.8 kB of ceremony, and the
/// server allows 3000 starts a minute: removed once an hour, ~66 minutes of them (~0.75 GB)
/// would pile up. The housekeeping removes them every minute, so the table holds their
/// lifetime of six minutes and at most one more.
#[tokio::test]
async fn expired_ceremonies_are_gone_within_a_minute() {
    use backend::auth::housekeeping::{every_minute, MinuteWork};
    use backend::auth::HOUSEKEEPING_INTERVAL;
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let db = &test.db;
    let auth = &test.state.auth;
    assert!(HOUSEKEEPING_INTERVAL.as_millis() as i64 <= MINUTE);
    // Started 8, 7, 6 minutes and 5 minutes before `now`: two expired more than one step ago,
    // one exactly now, one still running.
    let now = T0;
    let mut ids = Vec::new();
    for minutes_ago in [8, 7, 6, 5] {
        ids.push(
            db.store_ceremony(
                CeremonyKind::DiscoverableAuthentication,
                None,
                None,
                &serde_json::json!({}),
                now - minutes_ago * MINUTE,
            )
            .await
            .unwrap(),
        );
    }
    assert_eq!(
        every_minute(db, auth, now).await.unwrap().finished().await,
        MinuteWork {
            ceremonies: 3,
            notice_mails: 0
        }
    );
    let left: Vec<String> = sqlx::query_scalar("SELECT _id FROM webauthn_ceremonies")
        .fetch_all(&db.pool)
        .await
        .unwrap();
    assert_eq!(left, [ids[3].to_string()]);
    // A minute later the last one is gone too.
    let next = now + HOUSEKEEPING_INTERVAL.as_millis() as i64;
    assert_eq!(every_minute(db, auth, next).await.unwrap().ceremonies, 1);
    test.drop().await;
}

/// A passkey notice mailed two days before `now`, which the hourly purge removes; its id.
async fn old_mailed_notice(db: &DB, user: &str, now: i64) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO account_notices (user_id, kind, detail, changed_at, claimed_at, mailed_at) \
         VALUES ($1, 'PasskeyAdded', 'alt', $2, $2, $2) RETURNING id",
    )
    .bind(user)
    .bind(now - 2 * 24 * 60 * MINUTE)
    .fetch_one(&db.pool)
    .await
    .unwrap()
}

async fn notice_left(db: &DB, id: i64) -> bool {
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM account_notices WHERE id = $1")
        .bind(id)
        .fetch_one(&db.pool)
        .await
        .unwrap();
    n == 1
}

/// The housekeeping on its own timers, as `main` starts it (`housekeeping::spawn` with
/// `Schedule::server`, whose intervals the unit test pins), here with a short minute: the minute's
/// run comes again and again (expired ceremonies go, a notice that became due goes out), and the
/// hour's does not run with it.
#[tokio::test]
async fn the_minute_housekeeping_runs_on_its_timer() {
    use backend::auth::housekeeping::{spawn_with, Schedule};
    use backend::auth::NOTICE_INTERVAL_MS;
    use std::sync::atomic::{AtomicI64, Ordering};
    use std::time::Duration;
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let db = &test.db;
    let (_, user, _) = session_of(db, "h@example.org", T0).await;
    let first = expired_ceremony(db, T0).await;
    let purged_at_start = old_mailed_notice(db, &user, T0).await;
    let clock = Arc::new(AtomicI64::new(T0));
    let now = clock.clone();
    let timers = spawn_with(
        test.db.clone(),
        test.state.auth.clone(),
        Schedule {
            minute: Duration::from_millis(50),
            hour: Duration::from_secs(3600),
            now: Arc::new(move || now.load(Ordering::SeqCst)),
        },
    );
    // The first runs of both, at once.
    assert!(eventually(|| async { !ceremony_left(db, &first).await }).await);
    assert!(eventually(|| async { !notice_left(db, purged_at_start).await }).await);
    // The runs after it: a ceremony that expires later goes too, and a passkey added now is
    // told by the timer (nothing else sends it here), then one added within the interval
    // once the clock is past it.
    let second = expired_ceremony(db, T0).await;
    let old = old_mailed_notice(db, &user, T0).await;
    db.register_passkey(&user, &software_passkey(), "Eins", T0)
        .await
        .unwrap()
        .unwrap();
    assert!(eventually(|| async { !ceremony_left(db, &second).await }).await);
    // The timer's run hands the mail over; the test sees it once the run did.
    let told = |count| {
        let test = &test;
        async move { test.count_to("h@example.org", PASSKEY_ADDED) == count }
    };
    assert!(eventually(|| told(1)).await);
    assert!(test.mails_to("h@example.org", PASSKEY_ADDED, 1)[0]
        .text
        .contains("„Eins“"));
    // The send marks its notice mailed after the mailer took it; a clock moved past the
    // interval before that would let a run take the notice over and name it again.
    assert!(
        eventually(|| async {
            notices_of(db, &user)
                .await
                .iter()
                .any(|(name, _, mailed_at, _)| name == "Eins" && mailed_at.is_some())
        })
        .await
    );
    db.register_passkey(&user, &software_passkey(), "Zwei", T0 + MINUTE)
        .await
        .unwrap()
        .unwrap();
    clock.store(T0 + NOTICE_INTERVAL_MS, Ordering::SeqCst);
    assert!(eventually(|| told(2)).await);
    assert!(test.mails_to("h@example.org", PASSKEY_ADDED, 2)[1]
        .text
        .contains("„Zwei“"));
    // The hour's purge ran once, at the start, before the old notice was there.
    assert!(notice_left(db, old).await);
    for timer in timers {
        timer.abort();
    }
    test.drop().await;
}

/// The hour's purge on its own timer, here a short one, comes again and again, and the minute's run
/// does not run with it.
#[tokio::test]
async fn the_hourly_purge_runs_on_its_timer() {
    use backend::auth::housekeeping::{spawn_with, Schedule};
    use std::time::Duration;
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let db = &test.db;
    let (_, user, _) = session_of(db, "p@example.org", T0).await;
    let first = expired_ceremony(db, T0).await;
    let timers = spawn_with(
        test.db.clone(),
        test.state.auth.clone(),
        Schedule {
            minute: Duration::from_secs(3600),
            hour: Duration::from_millis(50),
            now: Arc::new(|| T0),
        },
    );
    // The minute's first run, at once.
    assert!(eventually(|| async { !ceremony_left(db, &first).await }).await);
    let ceremony = expired_ceremony(db, T0).await;
    for _ in 0..3 {
        let old = old_mailed_notice(db, &user, T0).await;
        assert!(eventually(|| async { !notice_left(db, old).await }).await);
    }
    assert!(ceremony_left(db, &ceremony).await);
    for timer in timers {
        timer.abort();
    }
    test.drop().await;
}

/// "Going back" step 1 (`deployment/own-auth/back1-old-server.sh`), its deletion read from the
/// script: the old server never deletes anything of the own login, so the way back deletes
/// what the privacy notice promises to delete within days, while no server runs. Passkeys, the
/// `users` columns, the server's keys and the account notices not mailed yet of the last day
/// stay; the counts it prints are of what went. The script reads the wall clock, so the
/// notices here are dated by it.
#[tokio::test]
async fn going_back_deletes_what_only_the_new_server_would_purge() {
    use backend::auth::now_ms;
    let script = include_str!("../../deployment/own-auth/back1-old-server.sh");
    let deletions: Vec<&str> = script
        .lines()
        .filter_map(|line| {
            line.trim()
                .strip_prefix(r#"DELETED=$(owner_sql ""#)?
                .strip_suffix(r#"")"#)
        })
        .collect();
    assert_eq!(deletions.len(), 1, "one deletion in 'Going back' step 1");
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let db = &test.db;
    let now = now_ms();
    let (_, user, _) = session_of(db, "m@example.org", now).await;
    session_of(db, "n@example.org", now).await;
    link(db, "new@example.org", now).await;
    db.store_ceremony(
        CeremonyKind::DiscoverableAuthentication,
        None,
        None,
        &serde_json::json!({}),
        now,
    )
    .await
    .unwrap();
    db.register_passkey(&user, &software_passkey(), "Bleibt", now)
        .await
        .unwrap()
        .unwrap();
    old_mailed_notice(db, &user, now).await;
    // Not mailed, its change more than a day old: the privacy notice's day is over.
    sqlx::query(
        "INSERT INTO account_notices (user_id, kind, detail, changed_at) \
         VALUES ($1, 'PasskeyRemoved', 'Verfallen', $2)",
    )
    .bind(&user)
    .bind(now - 24 * 60 * MINUTE - MINUTE)
    .execute(&db.pool)
    .await
    .unwrap();
    let t = &test;
    let count = |table: &'static str| async move {
        let n: i64 = t.scalar(&format!("SELECT count(*) FROM {table}")).await;
        n
    };
    assert_eq!(
        (count("sessions").await, count("magic_link_tokens").await),
        (2, 3)
    );
    let keys = count("auth_keys").await;
    let deleted: String = test.scalar(deletions[0]).await;
    assert_eq!(
        deleted,
        "2 sessions, 3 links, 1 ceremonies, 2 account notices (mailed, or older than a day)"
    );
    for table in ["sessions", "magic_link_tokens", "webauthn_ceremonies"] {
        assert_eq!(count(table).await, 0, "{table}");
    }
    assert_eq!(
        notices_of(db, &user).await,
        [("Bleibt".to_string(), None, None, None)]
    );
    assert_eq!(count("webauthn_credentials").await, 1);
    assert_eq!(count("auth_keys").await, keys);
    let email: Option<String> = test
        .scalar(&format!("SELECT email FROM users WHERE _id = '{user}'"))
        .await;
    assert_eq!(email.as_deref(), Some("m@example.org"));
    test.drop().await;
}

/// `main.rs` without its comments. No test compiles it, so the tests of what it does read its
/// source.
fn main_code() -> String {
    include_str!("../src/main.rs")
        .lines()
        .map(|line| line.split("//").next().unwrap())
        .collect::<Vec<_>>()
        .join("\n")
}

/// The server starts the housekeeping: the call before the server starts to serve.
#[test]
fn main_starts_the_housekeeping() {
    let code = main_code();
    let calls: Vec<_> = code
        .match_indices("backend::auth::housekeeping::spawn(")
        .collect();
    assert_eq!(calls.len(), 1, "main.rs starts the housekeeping once");
    let serve = code.find("axum::serve(").expect("main.rs serves");
    assert!(calls[0].0 < serve, "before serving");
}

/// The login's mails go over the mail connections kept for them: `main` gives the login the
/// `login` mailer of `SmtpMailers` (or the dev mail log), never the member-data one.
#[test]
fn main_gives_the_login_its_own_mail_connections() {
    let code = main_code();
    assert_eq!(code.matches("SmtpMailers::new(").count(), 1, "{code}");
    assert_eq!(
        code.matches("SmtpMailers::new(smtp.clone()).login\n")
            .count(),
        1,
        "{code}"
    );
    assert!(!code.contains(".member"), "{code}");
    assert_eq!(
        code.matches("AuthContext::builder(settings, mailer)")
            .count(),
        1,
        "{code}"
    );
}

#[tokio::test]
async fn the_decoy_key_is_made_once_and_kept() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let first = test.db.auth_key(DECOY_KEY_NAME).await.unwrap();
    let keys = (0..4).map(|_| {
        let db = test.db.clone();
        tokio::spawn(async move { db.auth_key(DECOY_KEY_NAME).await.unwrap() })
    });
    for key in keys {
        assert_eq!(key.await.unwrap(), first);
    }
    // A second start of the server (AuthTest::with loaded it once already).
    let context = backend::auth::AuthContext::builder(
        auth_support::settings(),
        Arc::new(backend::auth::mail::RecordingMailer::default()),
    )
    .load(&test.db)
    .await
    .unwrap();
    assert_eq!(context.decoy_key(), first);
    assert_eq!(test.state.auth.decoy_key(), first);
    assert_ne!(first, [0; 32]);
    assert_eq!(
        test.scalar::<i64>("SELECT count(*) FROM auth_keys").await,
        1
    );
    test.drop().await;
}

/// A login sets nobody's capabilities: they are set on the admin page or by SQL only.
#[tokio::test]
async fn a_login_changes_no_capabilities() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let db = &test.db;
    test.execute(
        "INSERT INTO users (_id, email, capabilities) VALUES \
         ('admin', 'admin@example.org', '{GetUsers}'), \
         ('editor', 'editor@example.org', '{UpdateMeetings,UpdateDocuments}')",
    )
    .await;
    let capabilities = |email: &'static str| async move {
        sqlx::query_scalar::<_, Vec<String>>(
            "SELECT capabilities::text[] FROM users WHERE email = $1",
        )
        .bind(email)
        .fetch_one(&db.pool)
        .await
        .unwrap()
    };
    for (email, at) in [("admin@example.org", T0), ("editor@example.org", T0 + 1)] {
        let hash = link(db, email, at).await;
        db.login_with_magic_link(&hash, None, at)
            .await
            .unwrap()
            .unwrap();
    }
    db.dev_login("admin@example.org", None, T0 + 2)
        .await
        .unwrap()
        .unwrap();
    let new = db
        .dev_login("new@example.org", None, T0 + 3)
        .await
        .unwrap()
        .unwrap();
    assert!(new.created);
    assert_eq!(capabilities("admin@example.org").await, ["GetUsers"]);
    assert_eq!(
        capabilities("editor@example.org").await,
        ["UpdateMeetings", "UpdateDocuments"]
    );
    assert!(capabilities("new@example.org").await.is_empty());
    test.drop().await;
}

/// A member created by the board, in one transaction: the user, created at the given time, the
/// membership and the contact address as login email, unless another account has it or it
/// cannot be one.
#[tokio::test]
async fn a_board_created_member_gets_a_free_address_only() {
    use backend::types::AdminCreateMemberLoginEmail::{Set, Taken, Unusable};
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let db = &test.db;
    test.execute("INSERT INTO users (_id, email) VALUES ('taken', 'taken@example.org')")
        .await;
    let login_of = |user: String| async move {
        sqlx::query_as::<_, (Option<String>, Option<i64>, String)>(
            "SELECT u.email, u.email_verified_at, m.email FROM users u \
             JOIN members m ON m.user_id = u._id WHERE u._id = $1",
        )
        .bind(user)
        .fetch_one(&db.pool)
        .await
        .unwrap()
    };
    let created_at = |user: String| async move {
        sqlx::query_scalar::<_, Option<i64>>("SELECT created_at FROM users WHERE _id = $1")
            .bind(user)
            .fetch_one(&db.pool)
            .await
            .unwrap()
    };
    let (free, outcome) = db
        .create_member(
            submitted_member(" Free@Example.org "),
            Some(" Free@Example.org "),
            T0,
        )
        .await
        .unwrap();
    assert_eq!(outcome, Set);
    assert_eq!(free.len(), 30);
    assert_eq!(
        login_of(free.clone()).await,
        (
            Some("free@example.org".to_string()),
            None,
            " Free@Example.org ".to_string()
        )
    );
    // The account is as old as the board's entry, also after the member's first login.
    assert_eq!(created_at(free.clone()).await, Some(T0));
    let (_, logged_in, _) = session_of(db, "free@example.org", T0 + MINUTE).await;
    assert_eq!(logged_in, free);
    assert_eq!(created_at(free).await, Some(T0));
    let (taken, outcome) = db
        .create_member(
            submitted_member("TAKEN@example.org"),
            Some("TAKEN@example.org"),
            T0 + 1,
        )
        .await
        .unwrap();
    assert_eq!(outcome, Taken);
    assert_eq!(
        login_of(taken.clone()).await.0,
        None,
        "the member exists without one"
    );
    assert_eq!(created_at(taken).await, Some(T0 + 1));
    let (unusable, outcome) = db
        .create_member(submitted_member("x@y"), None, T0 + 2)
        .await
        .unwrap();
    assert_eq!(outcome, Unusable);
    assert_eq!(login_of(unusable.clone()).await.0, None);
    assert_eq!(created_at(unusable).await, Some(T0 + 2));
    // Two at once for one address: one gets it, the other none, neither fails.
    let both = [0, 1].map(|_| {
        let db = test.db.clone();
        tokio::spawn(async move {
            db.create_member(
                submitted_member("race@example.org"),
                Some("race@example.org"),
                T0,
            )
            .await
            .unwrap()
            .1
        })
    });
    let mut outcomes = Vec::new();
    for one in both {
        outcomes.push(one.await.unwrap());
    }
    outcomes.sort_by_key(|outcome| *outcome == Taken);
    assert_eq!(outcomes, [Set, Taken]);
    // A database error leaves nothing behind: no user without its membership.
    let users: i64 = test.scalar("SELECT count(*) FROM users").await;
    test.execute(
        "CREATE FUNCTION refuse() RETURNS trigger LANGUAGE plpgsql AS \
         $$ BEGIN RAISE EXCEPTION 'refused'; END $$",
    )
    .await;
    test.execute(
        "CREATE TRIGGER refuse BEFORE INSERT ON members FOR EACH ROW EXECUTE FUNCTION refuse()",
    )
    .await;
    assert!(db
        .create_member(
            submitted_member("late@example.org"),
            Some("late@example.org"),
            T0
        )
        .await
        .is_err());
    assert_eq!(
        test.scalar::<i64>("SELECT count(*) FROM users").await,
        users
    );
    test.drop().await;
}

/// Sixteen registrations at once for a user with nineteen passkeys take the last place once,
/// in every round: the count is read after the user's row lock, not in the statement that
/// waits for it, where each would see nineteen.
#[tokio::test(flavor = "multi_thread", worker_threads = 16)]
async fn concurrent_registrations_cannot_pass_the_passkey_cap() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let db = warmed(&test).await;
    for round in 0..10 {
        let (_, user, _) = session_of(&db, &format!("cap{round}@example.org"), T0).await;
        for i in 1..backend::auth::MAX_PASSKEYS {
            db.register_passkey(&user, &software_passkey(), &format!("n{i}"), T0 + i)
                .await
                .unwrap()
                .unwrap();
        }
        let passkeys: Vec<_> = (0..AT_ONCE).map(|_| software_passkey()).collect();
        let results = all_at_once(|i| {
            let db = db.clone();
            let user = user.clone();
            let passkey = passkeys[i].clone();
            async move {
                db.register_passkey(&user, &passkey, "gleichzeitig", T0 + 100)
                    .await
                    .unwrap()
            }
        })
        .await;
        let registered = results.iter().filter(|result| result.is_ok()).count();
        assert_eq!(registered, 1, "round {round}");
        assert!(results.iter().all(|result| matches!(
            result,
            Ok(_) | Err(backend::auth::store::RegisterProblem::TooManyPasskeys)
        )));
        assert_eq!(
            db.passkey_list(&user).await.unwrap().len(),
            backend::auth::MAX_PASSKEYS as usize,
            "round {round}"
        );
    }
    db.pool.close().await;
    test.drop().await;
}

/// A credential id is unique per user, not over all users: anyone can register any id with
/// attestation "none", and a refusal for another user's id would tell real ids from decoys.
#[tokio::test]
async fn passkeys_are_limited_per_user_and_unique_per_user() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let db = &test.db;
    let (_, user, _) = session_of(db, "k@example.org", T0).await;
    let (_, other, _) = session_of(db, "l@example.org", T0).await;
    let passkey = software_passkey();
    let info = db
        .register_passkey(&user, &passkey, "Erster", T0)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (info.name.as_str(), info.created_at, info.last_used_at),
        ("Erster", T0, None)
    );
    assert_eq!(
        db.register_passkey(&user, &passkey, "Nochmal", T0)
            .await
            .unwrap()
            .err(),
        Some(backend::auth::store::RegisterProblem::Exists)
    );
    let copy = db
        .register_passkey(&other, &passkey, "Kopie", T0)
        .await
        .unwrap()
        .unwrap();
    assert_ne!(copy.id, info.id);
    for i in 1..backend::auth::MAX_PASSKEYS {
        db.register_passkey(&user, &software_passkey(), &format!("n{i}"), T0 + i)
            .await
            .unwrap()
            .unwrap();
    }
    assert_eq!(
        db.register_passkey(&user, &software_passkey(), "zu viel", T0)
            .await
            .unwrap()
            .err(),
        Some(backend::auth::store::RegisterProblem::TooManyPasskeys)
    );
    let list = db.passkey_list(&user).await.unwrap();
    assert_eq!(list.len(), 20);
    assert_eq!(list[0].name, "n19", "newest first");
    let id = passkey_id(&info.id);
    assert!(db
        .rename_passkey(&other, &id, "fremd")
        .await
        .unwrap()
        .is_none());
    assert!(db.delete_passkey(&other, &id, T0).await.unwrap().is_none());
    let renamed = db.rename_passkey(&user, &id, "Neu").await.unwrap().unwrap();
    assert_eq!(renamed.name, "Neu");
    assert_eq!(
        db.delete_passkey(&user, &id, T0)
            .await
            .unwrap()
            .map(|deleted| deleted.name)
            .as_deref(),
        Some("Neu")
    );
    assert!(db.delete_passkey(&user, &id, T0).await.unwrap().is_none());
    // The other user's copy is still there.
    assert_eq!(db.passkey_list(&other).await.unwrap(), [copy]);
    test.drop().await;
}

/// The first registration start gives the user a WebAuthn user handle; every later one reads
/// it and writes nothing (the row's version stays), whatever new handle it offers.
#[tokio::test]
async fn a_user_handle_is_given_once_and_later_starts_write_nothing() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let db = &test.db;
    let (_, user, _) = session_of(db, "h@example.org", T0).await;
    let version = || async {
        let version: String = test
            .scalar(&format!(
                "SELECT xmin::text FROM users WHERE _id = '{user}'"
            ))
            .await;
        version
    };
    let first = uuid::Uuid::new_v4();
    let profile = db
        .registration_profile(&user, first)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(profile.webauthn_user_id, first);
    assert_eq!(profile.email.as_deref(), Some("h@example.org"));
    let given = version().await;
    let profile = db
        .registration_profile(&user, uuid::Uuid::new_v4())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(profile.webauthn_user_id, first);
    assert_eq!(version().await, given);
    assert!(db
        .registration_profile("nobody", uuid::Uuid::new_v4())
        .await
        .unwrap()
        .is_none());
    test.drop().await;
}

/// The second factors of an account: its passkeys as one, named first, then its
/// Authenticator-App once a code confirmed it. The list is empty exactly when the SQL function
/// `has_second_factor` says the account has none.
#[tokio::test]
async fn an_account_names_its_second_factors_a_passkey_first_and_only_a_confirmed_app() {
    use backend::types::SecondFactorKind::{Passkey, Totp};
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let db = &test.db;
    for (name, passkeys, app_confirmed, factors) in [
        ("none", 0, None, vec![]),
        ("passkey", 2, None, vec![Passkey]),
        ("unconfirmed", 0, Some(false), vec![]),
        ("confirmed", 0, Some(true), vec![Totp]),
        ("both", 1, Some(true), vec![Passkey, Totp]),
    ] {
        let (_, user, _) = session_of(db, &format!("{name}@example.org"), T0).await;
        for number in 0..passkeys {
            db.register_passkey(&user, &software_passkey(), &format!("Nr. {number}"), T0)
                .await
                .unwrap()
                .unwrap();
        }
        if let Some(confirmed) = app_confirmed {
            // Confirmed with the step of the confirming code, as the schema demands.
            sqlx::query(
                "INSERT INTO totp_secrets (user_id, secret, created_at, confirmed_at, \
                 last_used_step) VALUES ($1, $2, $3, $4, $5)",
            )
            .bind(&user)
            .bind(&[0x5a_u8; 20][..])
            .bind(T0)
            .bind(confirmed.then_some(T0 + MINUTE))
            .bind(confirmed.then_some((T0 + MINUTE) / 30_000))
            .execute(&db.pool)
            .await
            .unwrap();
        }
        assert_eq!(
            db.second_factors_of(&user).await.unwrap(),
            factors,
            "{name}"
        );
        let has_one: bool = test
            .scalar(&format!("SELECT has_second_factor('{user}')"))
            .await;
        assert_eq!(has_one, !factors.is_empty(), "{name}");
    }
    assert!(db.second_factors_of("nobody").await.unwrap().is_empty());
    test.drop().await;
}

/// What the store's methods make for the routes of the login: a session by link, by the dev
/// login or by a passkey alone records no second factor and no time of one, and a ceremony is
/// bound to no link. With a second factor or a link, the same statements are tested where they
/// are (`auth/store.rs`).
#[tokio::test]
async fn the_logins_record_no_second_factor_and_their_ceremonies_no_link() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let db = &test.db;
    let (session, user, _) = session_of(db, "anna@example.org", T0).await;
    db.dev_login("anna@example.org", None, T0 + 1)
        .await
        .unwrap()
        .unwrap();
    let passkey = software_passkey();
    db.register_passkey(&user, &passkey, "Handy", T0)
        .await
        .unwrap()
        .unwrap();
    db.login_with_passkey(
        PasskeyOwner::User(&user),
        passkey.cred_id(),
        None,
        T0 + 2,
        |stored: StoredPasskey| Some(stored.passkey),
    )
    .await
    .unwrap()
    .expect("the passkey logs in");
    let sessions: Vec<(String, bool, Option<String>, Option<i64>)> = sqlx::query_as(
        "SELECT method::text, credential_id IS NOT NULL, second_factor::text, second_factor_at \
         FROM sessions ORDER BY id",
    )
    .fetch_all(&db.pool)
    .await
    .unwrap();
    assert_eq!(
        sessions,
        [
            ("MagicLink".to_string(), false, None, None),
            ("Dev".to_string(), false, None, None),
            ("Passkey".to_string(), true, None, None),
        ]
    );

    let state = serde_json::json!({"x": 1});
    for (kind, user_id, session) in [
        (CeremonyKind::DiscoverableAuthentication, None, None),
        (CeremonyKind::Authentication, Some(user.as_str()), None),
        (
            CeremonyKind::Registration,
            Some(user.as_str()),
            Some(session),
        ),
    ] {
        let id = db
            .store_ceremony(kind, user_id, session, &state, T0)
            .await
            .unwrap();
        let bound: Option<i64> = test
            .scalar("SELECT magic_link_token_id FROM webauthn_ceremonies")
            .await;
        assert_eq!(bound, None, "{kind:?}");
        let taken = db
            .take_ceremony(&id, session, T0 + 1)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(taken.kind, kind);
    }
    test.drop().await;
}

/// `passkey` with its signature counter at `counter`, as an assertion that counted moves it.
fn with_counter(
    passkey: &webauthn_rs::prelude::Passkey,
    counter: u64,
) -> webauthn_rs::prelude::Passkey {
    let mut json = serde_json::to_value(passkey).unwrap();
    json["cred"]["counter"] = counter.into();
    serde_json::from_value(json).unwrap()
}

/// The check of a passkey writes only for an answer `verify` took: then the passkey is stored
/// as `verify` returned it, with the time of its use. A refusal by `verify` and a credential
/// the owner does not have leave the passkey, the account and the sessions as they were.
#[tokio::test]
async fn a_passkey_is_stored_as_verify_returned_it_and_a_refusal_writes_nothing() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let db = &test.db;
    let (_, user, _) = session_of(db, "anna@example.org", T0).await;
    let passkey = software_passkey();
    db.register_passkey(&user, &passkey, "Handy", T0)
        .await
        .unwrap()
        .unwrap();
    let written = "SELECT (SELECT passkey::text || coalesce(last_used_at::text, ' unused') \
                   FROM webauthn_credentials) || ' ' || (SELECT last_login_at::text FROM users) \
                   || ' ' || (SELECT count(*)::text FROM sessions)";
    let before: String = test.scalar(written).await;

    let refused = db
        .login_with_passkey(
            PasskeyOwner::User(&user),
            passkey.cred_id(),
            None,
            T0 + 1,
            |_| None,
        )
        .await
        .unwrap();
    assert!(refused.is_none());
    let unknown = db
        .login_with_passkey(PasskeyOwner::User(&user), &[9; 16], None, T0 + 1, |_| {
            panic!("verify was asked")
        })
        .await
        .unwrap();
    assert!(unknown.is_none());
    assert_eq!(test.scalar::<String>(written).await, before);

    assert_eq!(counter_of(&passkey), 0);
    let session = db
        .login_with_passkey(
            PasskeyOwner::User(&user),
            passkey.cred_id(),
            None,
            T0 + 2,
            |stored: StoredPasskey| Some(with_counter(&stored.passkey, 7)),
        )
        .await
        .unwrap()
        .expect("the passkey logs in");
    assert_eq!(session.user_id, user);
    let (counter, last_used_at): (i64, Option<i64>) = sqlx::query_as(
        "SELECT (passkey #>> '{cred,counter}')::bigint, last_used_at FROM webauthn_credentials",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!((counter, last_used_at), (7, Some(T0 + 2)));
    // The session names the passkey's row.
    let passkey_id: String = test.scalar("SELECT _id FROM webauthn_credentials").await;
    let recorded: Option<String> = test
        .scalar("SELECT credential_id FROM sessions WHERE method = 'Passkey'")
        .await;
    assert_eq!(recorded, Some(passkey_id));
    test.drop().await;
}
