//! Migration 2 of the own login (`migrations-sql/0002_own_auth.sql`) against a real Postgres,
//! in a schema per test (`db_support`): its constraints, that the statements of the server
//! from before it still work on it, and the rollback drill of deployment/README.md (park the
//! migration's row, the old server's migrator starts, the row back makes it whole again).

#![forbid(unsafe_code)]

use backend::db::MIGRATOR;
use sqlx::migrate::Migrator;
use sqlx::postgres::PgPool;
use sqlx::{AssertSqlSafe, Connection};

mod db_support;
mod drop_guard;
use db_support::TestSchema;

async fn execute(pool: &PgPool, sql: &str) -> Result<(), sqlx::Error> {
    sqlx::query(AssertSqlSafe(sql.to_string()))
        .execute(pool)
        .await
        .map(|_| ())
}

/// The constraint a statement broke.
async fn refused_by(pool: &PgPool, sql: &str) -> String {
    match execute(pool, sql).await {
        Ok(()) => panic!("accepted: {sql}"),
        Err(sqlx::Error::Database(e)) => e.constraint().unwrap_or("-").to_string(),
        Err(e) => panic!("{sql}: {e}"),
    }
}

#[tokio::test]
async fn login_emails_are_stored_folded_once_and_only_with_an_address() {
    let Some(schema) = TestSchema::new().await else {
        return;
    };
    let db = schema.migrated(2).await;
    let pool = &db.pool;
    execute(pool, "INSERT INTO users (_id) VALUES ('old')")
        .await
        .unwrap();
    for (sql, constraint) in [
        (
            "INSERT INTO users (_id, email) VALUES ('a', 'Anna@example.org')",
            "users_email_normalized",
        ),
        (
            "INSERT INTO users (_id, email) VALUES ('a', 'ÄNNE@example.org')",
            "users_email_normalized",
        ),
        (
            "INSERT INTO users (_id, email) VALUES ('a', ' anna@example.org')",
            "users_email_normalized",
        ),
        (
            "INSERT INTO users (_id, email) VALUES ('a', '')",
            "users_email_normalized",
        ),
        // "ö" as "o" and a combining diaeresis (NFD): not the one spelling, which is NFC.
        (
            "INSERT INTO users (_id, email) VALUES ('a', 'jo\u{308}rg@example.org')",
            "users_email_normalized",
        ),
        (
            "INSERT INTO users (_id, email_verified_at) VALUES ('a', 1)",
            "users_email_verified_has_email",
        ),
        (
            "UPDATE users SET email_verified_at = 1 WHERE _id = 'old'",
            "users_email_verified_has_email",
        ),
    ] {
        assert_eq!(refused_by(pool, sql).await, constraint, "{sql}");
    }
    // Folded by Postgres with Unicode case mapping, not only ASCII, and to NFC.
    execute(
        pool,
        "INSERT INTO users (_id, email) VALUES ('a', fold_login_email(' ÄNNE@Example.ORG ')), \
         ('j', fold_login_email('JO\u{308}RG@example.org'))",
    )
    .await
    .unwrap();
    let stored: Vec<String> =
        sqlx::query_scalar("SELECT email FROM users WHERE _id IN ('a', 'j') ORDER BY _id")
            .fetch_all(pool)
            .await
            .unwrap();
    assert_eq!(stored, ["änne@example.org", "j\u{f6}rg@example.org"]);
    let sql = "INSERT INTO users (_id, email) VALUES ('b', 'änne@example.org')";
    assert_eq!(refused_by(pool, sql).await, "users_email_key");
    // The decomposed and the composed spelling fold to one address, which is taken.
    let sql =
        "INSERT INTO users (_id, email) VALUES ('b', fold_login_email('jo\u{308}rg@example.org'))";
    assert_eq!(refused_by(pool, sql).await, "users_email_key");
    // The other columns that hold a login email accept only the one spelling too.
    for (sql, constraint) in [
        (
            "INSERT INTO magic_link_tokens (token_hash, email, redirect_to, requester, \
             created_at, expires_at) VALUES (decode(repeat('00', 32), 'hex'), \
             'jo\u{308}rg@example.org', '/', decode(repeat('00', 32), 'hex'), 0, 1)",
            "magic_link_tokens_email_check",
        ),
        (
            "INSERT INTO account_notices (user_id, kind, to_email, changed_at) \
             VALUES ('a', 'LoginEmailChanged', 'jo\u{308}rg@example.org', 0)",
            "account_notices_to_email_check",
        ),
    ] {
        assert_eq!(refused_by(pool, sql).await, constraint, "{sql}");
    }
    // Many users without one.
    execute(pool, "INSERT INTO users (_id) VALUES ('c'), ('d')")
        .await
        .unwrap();
    let handle = "INSERT INTO users (_id, webauthn_user_id) VALUES \
                  ('e', '6f1d0c7e-3a52-4c1f-9a1e-2b8f0e3c4d5a'), \
                  ('f', '6f1d0c7e-3a52-4c1f-9a1e-2b8f0e3c4d5a')";
    assert_eq!(refused_by(pool, handle).await, "users_webauthn_user_id_key");
    drop(db);
    schema.drop().await;
}

#[tokio::test]
async fn sessions_links_credentials_and_ceremonies_keep_their_shape() {
    let Some(schema) = TestSchema::new().await else {
        return;
    };
    let db = schema.migrated(2).await;
    let pool = &db.pool;
    let hash = "'\\x0000000000000000000000000000000000000000000000000000000000000001'";
    execute(
        pool,
        "INSERT INTO users (_id, email) VALUES ('u', 'u@example.org')",
    )
    .await
    .unwrap();
    let session = format!(
        "INSERT INTO sessions (token_hash, user_id, method, created_at, last_seen_at, \
         idle_expires_at, absolute_expires_at) VALUES ({hash}, 'u', 'MagicLink', 0, 0, 10, 20) \
         RETURNING id"
    );
    let session_id: i64 = sqlx::query_scalar(AssertSqlSafe(session.clone()))
        .fetch_one(pool)
        .await
        .unwrap();
    // The same hash twice, a short hash, an idle expiry past the absolute one.
    for (sql, constraint) in [
        (session.clone(), "sessions_token_hash_key"),
        (
            session.replace(hash, "'\\x01'"),
            "sessions_token_hash_check",
        ),
        (
            session
                .replace(hash, &hash.replace("01'", "02'"))
                .replace("10, 20", "30, 20"),
            "sessions_check",
        ),
        (
            format!(
                "INSERT INTO magic_link_tokens (token_hash, email, redirect_to, requester, \
                 created_at, expires_at) VALUES ({hash}, 'U@example.org', '/ich', {hash}, 0, 1)"
            ),
            "magic_link_tokens_email_check",
        ),
        // The requester is a 32-byte HMAC, never an address in clear.
        (
            format!(
                "INSERT INTO magic_link_tokens (token_hash, email, redirect_to, requester, \
                 created_at, expires_at) VALUES ({hash}, 'u@example.org', '/ich', \
                 '\\x7f000001', 0, 1)"
            ),
            "magic_link_tokens_requester_check",
        ),
        (
            "INSERT INTO webauthn_credentials (_id, user_id, credential_id, passkey, name, \
             created_at) VALUES ('c', 'u', decode(repeat('01', 16), 'hex'), '{}', '', 0)"
                .to_string(),
            "webauthn_credentials_name_check",
        ),
        // A credential id of 16 to 1023 bytes, as the server registers them.
        (
            "INSERT INTO webauthn_credentials (_id, user_id, credential_id, passkey, name, \
             created_at) VALUES ('c', 'u', decode(repeat('01', 15), 'hex'), '{}', 'n', 0)"
                .to_string(),
            "webauthn_credentials_credential_id_check",
        ),
        (
            "INSERT INTO webauthn_credentials (_id, user_id, credential_id, passkey, name, \
             created_at) VALUES ('c', 'u', decode(repeat('01', 1024), 'hex'), '{}', 'n', 0)"
                .to_string(),
            "webauthn_credentials_credential_id_check",
        ),
        (
            format!(
                "INSERT INTO account_notices (user_id, kind, detail, changed_at) \
                 VALUES ('u', 'PasskeyAdded', '{}', 0)",
                "x".repeat(65)
            ),
            "account_notices_detail_check",
        ),
        // Mailed only as the mail of a claim: at its time, never without.
        (
            "INSERT INTO account_notices (user_id, kind, detail, changed_at, mailed_at) \
             VALUES ('u', 'PasskeyAdded', 'n', 0, 5)"
                .to_string(),
            "account_notices_check",
        ),
        (
            "INSERT INTO account_notices (user_id, kind, detail, changed_at, claimed_at, \
             mailed_at) VALUES ('u', 'PasskeyAdded', 'n', 0, 4, 5)"
                .to_string(),
            "account_notices_check",
        ),
    ] {
        assert_eq!(refused_by(pool, &sql).await, constraint, "{sql}");
    }
    // A registration needs its session, a login has none; a discoverable login no user.
    let ceremony = |index: usize, kind: &str, user: &str, session: &str| {
        format!(
            "INSERT INTO webauthn_ceremonies (_id, kind, user_id, session_id, state, created_at, \
             expires_at) VALUES ('c{index}', '{kind}', {user}, {session}, '{{}}', 0, 1)"
        )
    };
    let id = session_id.to_string();
    for (index, (kind, user, session, ok)) in [
        ("Registration", "'u'", id.as_str(), true),
        ("Registration", "'u'", "NULL", false),
        ("Registration", "NULL", id.as_str(), false),
        ("Authentication", "'u'", "NULL", true),
        ("Authentication", "NULL", "NULL", true),
        ("Authentication", "'u'", id.as_str(), false),
        ("DiscoverableAuthentication", "NULL", "NULL", true),
        ("DiscoverableAuthentication", "'u'", "NULL", false),
    ]
    .into_iter()
    .enumerate()
    {
        let sql = ceremony(index, kind, user, session);
        assert_eq!(execute(pool, &sql).await.is_ok(), ok, "{sql}");
    }
    execute(
        pool,
        "INSERT INTO webauthn_credentials (_id, user_id, credential_id, passkey, name, created_at) \
         VALUES ('c', 'u', decode(repeat('01', 1023), 'hex'), '{}', 'Handy', 0)",
    )
    .await
    .unwrap();
    execute(
        pool,
        "INSERT INTO account_notices (user_id, kind, detail, changed_at) \
         VALUES ('u', 'PasskeyRemoved', 'Handy', 0)",
    )
    .await
    .unwrap();
    // Only a passkey login's session names a passkey. A notice of a passkey names it, one of a
    // changed login email names nothing and has its recipient.
    for (sql, constraint) in [
        (
            session
                .replace(hash, &hash.replace("01'", "03'"))
                .replace("method, created_at", "method, credential_id, created_at")
                .replace("'MagicLink', 0", "'MagicLink', 'c', 0"),
            "sessions_check1",
        ),
        (
            "INSERT INTO account_notices (user_id, kind, changed_at) \
             VALUES ('u', 'PasskeyAdded', 0)"
                .to_string(),
            "account_notices_check1",
        ),
        (
            "INSERT INTO account_notices (user_id, kind, detail, to_email, changed_at) \
             VALUES ('u', 'LoginEmailChanged', 'x', 'alt@example.org', 0)"
                .to_string(),
            "account_notices_check1",
        ),
        (
            "INSERT INTO account_notices (user_id, kind, changed_at) \
             VALUES ('u', 'LoginEmailChanged', 0)"
                .to_string(),
            "account_notices_check2",
        ),
    ] {
        assert_eq!(refused_by(pool, &sql).await, constraint, "{sql}");
    }
    // The same rows as the schema takes them.
    for sql in [
        session
            .replace(hash, &hash.replace("01'", "03'"))
            .replace("method, created_at", "method, credential_id, created_at")
            .replace("'MagicLink', 0", "'Passkey', 'c', 0"),
        "INSERT INTO account_notices (user_id, kind, to_email, changed_at) \
         VALUES ('u', 'LoginEmailChanged', 'alt@example.org', 0)"
            .to_string(),
    ] {
        execute(pool, &sql).await.unwrap();
    }
    // A deleted user takes sessions, credentials, ceremonies and notices along.
    execute(pool, "DELETE FROM users WHERE _id = 'u'")
        .await
        .unwrap();
    // The two login ceremonies without a user stay.
    for (table, left) in [
        ("sessions", 0),
        ("webauthn_credentials", 0),
        ("webauthn_ceremonies", 2),
        ("account_notices", 0),
    ] {
        let count: i64 = sqlx::query_scalar(AssertSqlSafe(format!("SELECT count(*) FROM {table}")))
            .fetch_one(pool)
            .await
            .unwrap();
        assert_eq!(count, left, "{table}");
    }
    drop(db);
    schema.drop().await;
}

/// What the server from before migration 2 does with users: create them by id, store a
/// membership, read one and the member list. None of it may notice the new columns.
#[tokio::test]
async fn the_server_from_before_still_works_on_the_new_schema() {
    let Some(schema) = TestSchema::new().await else {
        return;
    };
    let db = schema.migrated(2).await;
    db.create_user("old-user").await.unwrap();
    db.create_user("old-user").await.unwrap();
    assert!(db
        .update_member_data("old-user", db_support::submitted_member("Alex@Example.org"))
        .await
        .unwrap());
    // A row the own login made, with every new column filled, next to it.
    execute(
        &db.pool,
        "INSERT INTO users (_id, email, email_verified_at, created_at, last_login_at, \
         webauthn_user_id) VALUES ('new-user', 'new@example.org', 1, 1, 1, gen_random_uuid())",
    )
    .await
    .unwrap();
    let user = db.get_user("old-user").await.unwrap().unwrap();
    assert_eq!(user.member.unwrap().email, "Alex@Example.org");
    let new = serde_json::to_value(db.get_user("new-user").await.unwrap().unwrap()).unwrap();
    assert_eq!(
        new,
        serde_json::json!({"_id": "new-user", "member": null, "capabilities": []}),
        "User gains no field"
    );
    let (users, total) = db.get_users(None, 0, None, None, None).await.unwrap();
    assert_eq!((users.len(), total), (1, 1));
    sqlx::query(
        "INSERT INTO users (_id, seq, capabilities, extra) VALUES ($1, $2, $3::user_capability[], $4) \
         ON CONFLICT (_id) DO UPDATE SET seq = EXCLUDED.seq, capabilities = EXCLUDED.capabilities, \
         extra = EXCLUDED.extra",
    )
    .bind("migrated")
    .bind(1000_i64)
    .bind(vec!["UpdateDocuments"])
    .bind(serde_json::json!({"admin": true}))
    .execute(&db.pool)
    .await
    .unwrap();
    drop(db);
    schema.drop().await;
}

/// deployment/README.md "The own login", going back: the row of migration 2 is parked, the
/// image from before (whose migrator knows only 0001) starts on the database, and forward
/// again the parked row makes the full migrator a no-op.
#[tokio::test]
async fn the_rollback_drill() {
    let Some(schema) = TestSchema::new().await else {
        return;
    };
    let db = schema.migrated(2).await;
    let pool = &db.pool;
    execute(
        pool,
        "INSERT INTO users (_id, email) VALUES ('u', 'u@example.org')",
    )
    .await
    .unwrap();

    // The image from before refuses a database with a migration it does not know.
    let old_dir = tempfile::tempdir().unwrap();
    std::fs::copy(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/migrations-sql/0001_initial.sql"
        ),
        old_dir.path().join("0001_initial.sql"),
    )
    .unwrap();
    let old = Migrator::new(old_dir.path()).await.unwrap();
    assert_eq!(old.iter().count(), 1);
    // On a connection of its own: sqlx returns this error with its migration lock still
    // held by the session (the old server exits on it, which ends the session).
    let mut refused_on = schema.connection().await;
    let refused = old.run(&mut refused_on).await.unwrap_err();
    assert!(
        matches!(refused, sqlx::migrate::MigrateError::VersionMissing(2)),
        "{refused}"
    );
    refused_on.close().await.unwrap();

    // Parked: the row is copied away and deleted.
    let parked: (i64, String, Vec<u8>) = sqlx::query_as(
        "SELECT version, description, checksum FROM _sqlx_migrations WHERE version = 2",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    let full_row: Vec<String> =
        sqlx::query_scalar("SELECT t::text FROM _sqlx_migrations t WHERE version = 2")
            .fetch_all(pool)
            .await
            .unwrap();
    // The checksum sqlx keeps is the SHA-384 of the file as it is: the rollout compares a
    // release's 0002_own_auth.sql with the parked row by `sha384sum`.
    {
        use sha2::{Digest, Sha384};
        let file = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/migrations-sql/0002_own_auth.sql"
        ))
        .unwrap();
        assert_eq!(parked.2, Sha384::digest(&file).to_vec());
    }
    execute(
        pool,
        "CREATE TABLE parked AS SELECT * FROM _sqlx_migrations WHERE version = 2",
    )
    .await
    .unwrap();
    execute(pool, "DELETE FROM _sqlx_migrations WHERE version = 2")
        .await
        .unwrap();
    old.run(pool).await.unwrap();
    // The old server works on it; the rows of the own login stay untouched.
    db.create_user("during-rollback").await.unwrap();
    assert!(db.get_user("u").await.unwrap().is_some());

    // Forward again: exactly the parked row back, and the full migrator has nothing to do.
    execute(pool, "INSERT INTO _sqlx_migrations SELECT * FROM parked")
        .await
        .unwrap();
    MIGRATOR.run(pool).await.unwrap();
    let back: (i64, String, Vec<u8>) = sqlx::query_as(
        "SELECT version, description, checksum FROM _sqlx_migrations WHERE version = 2",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(back, parked);
    let row_again: Vec<String> =
        sqlx::query_scalar("SELECT t::text FROM _sqlx_migrations t WHERE version = 2")
            .fetch_all(pool)
            .await
            .unwrap();
    assert_eq!(row_again, full_row);
    let email: Option<String> = sqlx::query_scalar("SELECT email FROM users WHERE _id = 'u'")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(email.as_deref(), Some("u@example.org"));
    drop(db);
    schema.drop().await;
}

/// The statements that delete by time or by a parent row find their rows by an index: the
/// hourly purges, the cascades from a deleted user or a purged session to their ceremonies,
/// the sessions of a deleted passkey, and the members whose contact address is a folded login
/// email. Asked with sequential scans off, so the plan shows whether an index fits the
/// statement at all (on a few rows the planner would scan either way).
#[tokio::test]
async fn deletes_by_time_and_by_parent_have_their_indexes() {
    let Some(schema) = TestSchema::new().await else {
        return;
    };
    let db = schema.migrated(1).await;
    drop(db);
    let mut connection = schema.connection().await;
    sqlx::query("SET enable_seqscan = off")
        .execute(&mut connection)
        .await
        .unwrap();
    for (statement, index) in [
        (
            "DELETE FROM sessions WHERE LEAST(idle_expires_at, revoked_at) < 1",
            "sessions_ended",
        ),
        // What the foreign key does when a passkey is deleted.
        (
            "UPDATE sessions SET credential_id = NULL WHERE credential_id = 'k'",
            "sessions_credential",
        ),
        (
            "DELETE FROM account_notices WHERE mailed_at < 1",
            "account_notices_purge",
        ),
        (
            "DELETE FROM webauthn_ceremonies WHERE user_id = 'u'",
            "webauthn_ceremonies_user",
        ),
        (
            "DELETE FROM webauthn_ceremonies WHERE session_id = 1",
            "webauthn_ceremonies_session",
        ),
        (
            "SELECT FROM members WHERE fold_login_email(email) = 'a@example.org'",
            "members_folded_email",
        ),
    ] {
        let plan: Vec<String> = sqlx::query_scalar(AssertSqlSafe(format!("EXPLAIN {statement}")))
            .fetch_all(&mut connection)
            .await
            .unwrap();
        let plan = plan.join("\n");
        assert!(
            plan.split_whitespace().any(|word| word == index),
            "{statement}:\n{plan}"
        );
    }
    connection.close().await.unwrap();
    schema.drop().await;
}
