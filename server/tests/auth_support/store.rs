//! What the store tests and the notice tests share: a fixed "now", stored links and sessions,
//! a passkey made by a software authenticator, concurrency on a warmed pool, statements that
//! wait for a lock, and the rows of the account notices.

use super::{AuthTest, DEADLINE};
use backend::auth::device::Device;
use backend::auth::ids::CeremonyId;
use backend::auth::tokens::new_token;
use backend::auth::{SessionRef, CEREMONY_LIFETIME_MS};
use backend::db::DB;
use std::sync::Arc;

/// The library's, which its own unit tests count from too.
pub const T0: i64 = backend::auth::T0;

pub const MINUTE: i64 = 60_000;

/// Two requesters of mailed links (`ClientKey::requester`).
pub const CLIENT_A: [u8; 32] = [0xa; 32];

pub const CLIENT_B: [u8; 32] = [0xb; 32];

/// A stored link for `email`, its hash.
pub async fn link(db: &DB, email: &str, now: i64) -> [u8; 32] {
    let token = new_token();
    let stored = db
        .store_magic_link(email, "/ich", &token.hash, &CLIENT_A, now)
        .await
        .unwrap();
    assert!(stored.is_some(), "stored");
    token.hash
}

/// The relying party of the tests' website, for a store method that takes one.
pub fn webauthn() -> webauthn_rs::Webauthn {
    let origin = url::Url::parse(super::UI_ORIGIN).unwrap();
    backend::auth::webauthn::relying_party(&origin).unwrap()
}

pub async fn session_of(db: &DB, email: &str, now: i64) -> (SessionRef, String, String) {
    let hash = link(db, email, now).await;
    let login = db
        .login_with_magic_link(&webauthn(), &hash, None, Device::default(), None, now)
        .await
        .unwrap()
        .unwrap();
    let session = login.session;
    (session.session, session.user_id, session.cookie_value)
}

/// How many calls run at once in the concurrency tests: a pool of this size, warmed.
pub const AT_ONCE: usize = 16;

/// A `DB` on a pool of [`AT_ONCE`] connections, all logged in before the test starts, so the
/// calls of [`all_at_once`] really run together instead of waiting for logins one after the
/// other: on a cold pool of four the limits would pass even without their lock.
/// Close its pool before `test.drop()`.
pub async fn warmed(test: &AuthTest) -> Arc<DB> {
    let pool = test.schema.pool(AT_ONCE as u32).await;
    let mut held = Vec::new();
    for _ in 0..AT_ONCE {
        held.push(pool.acquire().await.unwrap());
    }
    drop(held);
    Arc::new(DB::new(pool))
}

/// `call(i)` for `i` in `0..AT_ONCE`, each on a task of its own, released together by a
/// barrier. Run it on a multi-thread runtime.
pub async fn all_at_once<T, F, Fut>(call: F) -> Vec<T>
where
    F: Fn(usize) -> Fut,
    Fut: std::future::Future<Output = T> + Send + 'static,
    T: Send + 'static,
{
    let barrier = Arc::new(tokio::sync::Barrier::new(AT_ONCE));
    let tasks: Vec<_> = (0..AT_ONCE)
        .map(|i| {
            let barrier = barrier.clone();
            let call = call(i);
            tokio::spawn(async move {
                barrier.wait().await;
                call.await
            })
        })
        .collect();
    let mut results = Vec::new();
    for task in tasks {
        results.push(task.await.unwrap());
    }
    results
}

/// Waits until exactly `count` statements of the test wait for a lock (a row's, or an
/// advisory one): they have done everything up to it, and nothing after it.
pub async fn until_lock_waits(test: &AuthTest, count: i64, what: &str) {
    let started = std::time::Instant::now();
    loop {
        let waiting: i64 = test
            .scalar(&format!(
                "SELECT count(*) FROM pg_stat_activity WHERE application_name = '{}' \
                 AND wait_event_type = 'Lock'",
                test.schema.name
            ))
            .await;
        if waiting == count {
            return;
        }
        assert!(
            started.elapsed() < DEADLINE,
            "{what}: {waiting} of {count} wait for a lock"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

/// A stored passkey made by a software authenticator.
pub fn software_passkey() -> webauthn_rs::prelude::Passkey {
    use webauthn_authenticator_rs::{softpasskey::SoftPasskey, WebauthnAuthenticator};
    let origin = url::Url::parse("https://queer-augsburg.de").unwrap();
    let webauthn = backend::auth::webauthn::relying_party(&origin).unwrap();
    let (challenge, state) = webauthn
        .start_passkey_registration(uuid::Uuid::new_v4(), "u", "u", None)
        .unwrap();
    let response = SoftPasskey::new(true)
        .do_registration(origin, challenge)
        .unwrap();
    webauthn
        .finish_passkey_registration(&response, &state)
        .unwrap()
}

/// A login ceremony as a release with a login by passkey alone stored it (discoverable: no
/// account, no session, no link), started at `created_at`. No method of this server stores
/// one, so the row is written as that release wrote it. Its id.
pub async fn older_login_ceremony(db: &DB, created_at: i64) -> String {
    let id = CeremonyId::generate();
    sqlx::query(
        "INSERT INTO webauthn_ceremonies (_id, kind, state, created_at, expires_at) \
         VALUES ($1, 'DiscoverableAuthentication', '{}', $2, $3)",
    )
    .bind(id.as_str())
    .bind(created_at)
    .bind(created_at + CEREMONY_LIFETIME_MS)
    .execute(&db.pool)
    .await
    .unwrap();
    id.to_string()
}

/// An expired ceremony stored now; its id.
pub async fn expired_ceremony(db: &DB, now: i64) -> String {
    older_login_ceremony(db, now - CEREMONY_LIFETIME_MS - MINUTE).await
}

pub async fn ceremony_left(db: &DB, id: &str) -> bool {
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM webauthn_ceremonies WHERE _id = $1")
        .bind(id)
        .fetch_one(&db.pool)
        .await
        .unwrap();
    n == 1
}

/// The notices of `user`: (name, claimed_at, mailed_at, next_try_at), oldest first.
pub async fn notices_of(
    db: &DB,
    user: &str,
) -> Vec<(String, Option<i64>, Option<i64>, Option<i64>)> {
    sqlx::query_as(
        "SELECT detail, claimed_at, mailed_at, next_try_at FROM account_notices \
         WHERE user_id = $1 ORDER BY id",
    )
    .bind(user)
    .fetch_all(&db.pool)
    .await
    .unwrap()
}

/// A notice of a passkey change as `(change, name, at)`.
pub fn passkey_change(
    notice: &backend::auth::mail::AccountNotice,
) -> (backend::auth::mail::PasskeyChange, &str, i64) {
    match &notice.change {
        backend::auth::mail::AccountChange::Passkey { change, name } => {
            (*change, name.as_str(), notice.at_ms)
        }
        other => panic!("not a passkey change: {other:?}"),
    }
}

pub fn passkey_id(id: &str) -> backend::auth::ids::PasskeyId {
    backend::auth::ids::PasskeyId::parse(id).unwrap()
}
