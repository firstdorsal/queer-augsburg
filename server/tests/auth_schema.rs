//! The migrations of the own login (`migrations-sql/0002_own_auth.sql`) and of its second
//! factor (`…_second_factor.sql`) against a real Postgres, in a schema per test (`db_support`):
//! their constraints, that the statements of the server from before each still work on it, and
//! the rollback drill of deployment/README.md (park the rows of the migrations an older server
//! does not know, its migrator starts, the rows back make it whole again).

#![forbid(unsafe_code)]

use backend::db::MIGRATOR;
use sqlx::migrate::Migrator;
use sqlx::postgres::PgPool;
use sqlx::{AssertSqlSafe, Connection};
use std::collections::BTreeMap;
use std::path::PathBuf;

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

/// The files of `migrations-sql`, oldest first.
fn migration_files() -> Vec<PathBuf> {
    let directory = concat!(env!("CARGO_MANIFEST_DIR"), "/migrations-sql");
    let mut files: Vec<PathBuf> = std::fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    files.sort();
    files
}

/// The migrator of an older server: it knows only the first `known` migrations.
async fn older_migrator(known: usize) -> Migrator {
    let directory = tempfile::tempdir().unwrap();
    for file in &migration_files()[..known] {
        std::fs::copy(file, directory.path().join(file.file_name().unwrap())).unwrap();
    }
    let migrator = Migrator::new(directory.path()).await.unwrap();
    assert_eq!(migrator.iter().count(), known);
    migrator
}

/// How many migrations come before the one of the second factor. It is found by its name
/// (`…_second_factor.sql`), not by its number, which is given when its branch is merged.
fn migrations_before_the_second_factor() -> usize {
    migration_files()
        .iter()
        .position(|file| {
            let name = file.file_name().unwrap().to_str().unwrap();
            name.ends_with("_second_factor.sql")
        })
        .unwrap()
}

/// The CHECK constraints of `sessions`: name and definition.
async fn session_checks(pool: &PgPool) -> BTreeMap<String, String> {
    sqlx::query_as::<_, (String, String)>(
        "SELECT conname::text, pg_get_constraintdef(oid) FROM pg_constraint \
         WHERE conrelid = 'sessions'::regclass AND contype = 'c'",
    )
    .fetch_all(pool)
    .await
    .unwrap()
    .into_iter()
    .collect()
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
    // Only a session made with a passkey names one (the migration of the second factor gave
    // the rule its name and its second half). A notice of a passkey names it, one of a changed
    // login email names nothing and has its recipient.
    for (sql, constraint) in [
        (
            session
                .replace(hash, &hash.replace("01'", "03'"))
                .replace("method, created_at", "method, credential_id, created_at")
                .replace("'MagicLink', 0", "'MagicLink', 'c', 0"),
            "sessions_credential_factor",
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

/// The migration of the second factor on a database the server from before it has filled: the
/// rows stay, and of the CHECKs of `sessions` exactly one is replaced. 0002 gave `credential_id
/// IS NULL OR method = 'Passkey'` no name, so the migration finds it by its definition; the
/// constraints are read here before and after, and every other one is the same by name and
/// definition, beside the ones the migration adds under their names. The migrators end one
/// before that migration and with it, so a later migration that changes `sessions` again does
/// not change what is read here.
///
/// Each row from before gets an API id of its own: the column's default is volatile, so
/// Postgres asks it per row (a default asked once would give both rows one id, and the
/// column's unique constraint would then refuse the migration). No such row has a device.
#[tokio::test]
async fn the_second_factor_migration_widens_the_one_check_about_the_passkey_of_a_session() {
    let Some(schema) = TestSchema::new().await else {
        return;
    };
    let pool = schema.pool(2).await;
    let before_it = migrations_before_the_second_factor();
    older_migrator(before_it).await.run(&pool).await.unwrap();
    for sql in [
        "INSERT INTO users (_id, email) VALUES ('u', 'u@example.org')",
        "INSERT INTO webauthn_credentials (_id, user_id, credential_id, passkey, name, created_at) \
         VALUES ('c', 'u', decode(repeat('01', 16), 'hex'), '{}', 'Handy', 0)",
        // A link login and a passkey login of the server from before.
        "INSERT INTO sessions (token_hash, user_id, method, credential_id, created_at, \
         last_seen_at, idle_expires_at, absolute_expires_at) VALUES \
         (decode(repeat('01', 32), 'hex'), 'u', 'MagicLink', NULL, 0, 0, 10, 20), \
         (decode(repeat('02', 32), 'hex'), 'u', 'Passkey', 'c', 0, 0, 10, 20)",
        "INSERT INTO magic_link_tokens (token_hash, email, redirect_to, requester, created_at, \
         expires_at) VALUES (decode(repeat('00', 32), 'hex'), 'u@example.org', '/ich', \
         decode(repeat('00', 32), 'hex'), 0, 1)",
        "INSERT INTO webauthn_ceremonies (_id, kind, user_id, state, created_at, expires_at) \
         VALUES ('before', 'Authentication', 'u', '{}', 0, 1)",
    ] {
        execute(&pool, sql).await.unwrap();
    }
    let before = session_checks(&pool).await;
    assert_eq!(before.len(), 3, "{before:?}");
    let about_the_passkey: Vec<&String> = before
        .iter()
        .filter(|(_, definition)| definition.contains("credential_id"))
        .map(|(name, _)| name)
        .collect();
    assert_eq!(about_the_passkey.len(), 1, "{before:?}");
    let about_the_expiry = before
        .iter()
        .find(|(_, definition)| definition.contains("idle_expires_at"))
        .map(|(name, _)| name.clone())
        .unwrap();

    older_migrator(before_it + 1)
        .await
        .run(&pool)
        .await
        .unwrap();
    let mut expected = before.clone();
    expected.remove(about_the_passkey[0]);
    expected.insert(
        "sessions_credential_factor".to_string(),
        "CHECK (((credential_id IS NULL) OR (method = 'Passkey'::session_method) OR \
         (NOT (second_factor IS DISTINCT FROM 'Passkey'::session_second_factor))))"
            .to_string(),
    );
    for (name, definition) in [
        (
            "sessions_second_factor_with_its_time",
            "CHECK (((second_factor IS NULL) = (second_factor_at IS NULL)))",
        ),
        (
            "sessions_device_browser_length",
            "CHECK ((char_length(device_browser) <= 32))",
        ),
        (
            "sessions_device_os_length",
            "CHECK ((char_length(device_os) <= 32))",
        ),
        (
            "sessions_device_kind_known",
            "CHECK ((device_kind = ANY (ARRAY['Desktop'::text, 'Phone'::text, 'Tablet'::text])))",
        ),
    ] {
        expected.insert(name.to_string(), definition.to_string());
    }
    assert_eq!(session_checks(&pool).await, expected);
    let (rows, ids, devices): (i64, i64, i64) = sqlx::query_as(
        "SELECT count(*), count(DISTINCT public_id), \
         count(device_browser) + count(device_os) + count(device_kind) FROM sessions",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((rows, ids, devices), (2, 2, 0));
    let default: (String, String) = sqlx::query_as(
        "SELECT pg_get_expr(d.adbin, d.adrelid), p.provolatile::text \
         FROM pg_attrdef d JOIN pg_attribute a ON a.attrelid = d.adrelid AND a.attnum = d.adnum \
         JOIN pg_proc p ON p.oid = 'gen_random_uuid()'::regprocedure \
         WHERE d.adrelid = 'sessions'::regclass AND a.attname = 'public_id'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(default, ("gen_random_uuid()".to_string(), "v".to_string()));

    // The rows from before: no second factor, no failure, no link.
    let sessions: Vec<(String, Option<String>, bool)> = sqlx::query_as(
        "SELECT method::text, credential_id, second_factor IS NULL AND second_factor_at IS NULL \
         FROM sessions ORDER BY id",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        sessions,
        [
            ("MagicLink".to_string(), None, true),
            ("Passkey".to_string(), Some("c".to_string()), true)
        ]
    );
    let link: (i32, Option<i64>) =
        sqlx::query_as("SELECT second_factor_failures, voided_at FROM magic_link_tokens")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(link, (0, None));
    let ceremony_link: Option<i64> =
        sqlx::query_scalar("SELECT magic_link_token_id FROM webauthn_ceremonies")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(ceremony_link, None);

    // `factor` is the second factor and its time.
    let session = |number: u8, method: &str, credential: &str, factor: &str, idle: i64| {
        format!(
            "INSERT INTO sessions (token_hash, user_id, method, credential_id, second_factor, \
             second_factor_at, created_at, last_seen_at, idle_expires_at, absolute_expires_at) \
             VALUES (decode(repeat('{number:02x}', 32), 'hex'), 'u', '{method}', {credential}, \
             {factor}, 0, 0, {idle}, 20)"
        )
    };
    for (sql, constraint) in [
        // A second factor has its time, and there is no time without one.
        (
            session(3, "MagicLink", "NULL", "'Totp', NULL", 10),
            "sessions_second_factor_with_its_time",
        ),
        (
            session(3, "MagicLink", "NULL", "NULL, 5", 10),
            "sessions_second_factor_with_its_time",
        ),
        // A session names a passkey only if it was made with one: not with another second
        // factor, and not without any (where a rule written with `=` would be null and pass).
        (
            session(3, "MagicLink", "'c'", "'Totp', 5", 10),
            "sessions_credential_factor",
        ),
        (
            session(3, "MagicLink", "'c'", "NULL, NULL", 10),
            "sessions_credential_factor",
        ),
        (
            session(3, "Dev", "'c'", "NULL, NULL", 10),
            "sessions_credential_factor",
        ),
        // The other CHECK without a name is still there: the idle expiry within the absolute.
        (
            session(3, "MagicLink", "NULL", "NULL, NULL", 30),
            about_the_expiry.as_str(),
        ),
    ] {
        assert_eq!(refused_by(&pool, &sql).await, constraint, "{sql}");
    }
    for sql in [
        session(3, "MagicLink", "'c'", "'Passkey', 5", 10),
        session(4, "MagicLink", "NULL", "'Totp', 5", 10),
        session(5, "MagicLink", "NULL", "NULL, NULL", 10),
        session(6, "Dev", "NULL", "NULL, NULL", 10),
        // What a server from before this migration writes for a passkey login.
        session(7, "Passkey", "'c'", "NULL, NULL", 10),
    ] {
        execute(&pool, &sql).await.unwrap();
    }
    // A deleted passkey leaves its sessions without it, whichever way they named it.
    execute(&pool, "DELETE FROM webauthn_credentials WHERE _id = 'c'")
        .await
        .unwrap();
    let left: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT method::text, second_factor::text FROM sessions \
         WHERE credential_id IS NULL AND (method = 'Passkey' OR second_factor = 'Passkey') \
         ORDER BY id",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        left,
        [
            ("Passkey".to_string(), None),
            ("MagicLink".to_string(), Some("Passkey".to_string())),
            ("Passkey".to_string(), None)
        ]
    );
    pool.close().await;
    schema.drop().await;
}

/// The migration drops nothing it is not sure about: without the CHECK of 0002 about a
/// session's passkey, or with a second CHECK that mentions `credential_id`, it fails, and the
/// database is left as it was (a migration is one transaction).
#[tokio::test]
async fn the_second_factor_migration_fails_unless_it_finds_exactly_the_check_it_replaces() {
    let before_it = migrations_before_the_second_factor();
    let with_it = older_migrator(before_it + 1).await;
    let its_version = with_it.iter().last().unwrap().version;
    for another in [false, true] {
        let Some(schema) = TestSchema::new().await else {
            return;
        };
        let pool = schema.pool(2).await;
        older_migrator(before_it).await.run(&pool).await.unwrap();
        let before = session_checks(&pool).await;
        let about_the_passkey = before
            .iter()
            .find(|(_, definition)| definition.contains("credential_id"))
            .map(|(name, _)| name.clone())
            .unwrap();
        let (change, found) = if another {
            (
                "ALTER TABLE sessions ADD CONSTRAINT sessions_another \
                 CHECK (credential_id <> 'x')"
                    .to_string(),
                format!("found: sessions_another, {about_the_passkey}"),
            )
        } else {
            (
                format!("ALTER TABLE sessions DROP CONSTRAINT {about_the_passkey}"),
                "found: none".to_string(),
            )
        };
        execute(&pool, &change).await.unwrap();
        let changed = session_checks(&pool).await;
        // On a connection of its own: sqlx returns this error with its migration lock still
        // held by the session.
        let mut refused_on = schema.connection().await;
        let refused = with_it.run(&mut refused_on).await.unwrap_err();
        refused_on.close().await.unwrap();
        assert!(
            matches!(
                refused,
                sqlx::migrate::MigrateError::ExecuteMigration(_, version)
                    if version == its_version
            ),
            "{refused}"
        );
        let message = format!("{refused:?}");
        assert!(
            message.contains("sessions must have exactly one CHECK that mentions credential_id")
                && message.contains(&found),
            "{message}"
        );
        assert_eq!(session_checks(&pool).await, changed);
        let (applied, anything_new): (i64, bool) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM _sqlx_migrations), \
             to_regclass('totp_secrets') IS NOT NULL \
             OR to_regtype('session_second_factor') IS NOT NULL",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!((applied, anything_new), (before_it as i64, false));
        pool.close().await;
        schema.drop().await;
    }
}

/// What the migration of the second factor gives a session for the list of an account's
/// logins: an id for the API that no two sessions share, also when a statement names no
/// such column (as the INSERT of a server from before the migration does not), and the
/// device of the login as three texts, each null or within its CHECK.
#[tokio::test]
async fn a_session_has_an_api_id_of_its_own_and_a_device_within_its_checks() {
    let Some(schema) = TestSchema::new().await else {
        return;
    };
    let db = schema.migrated(2).await;
    let pool = &db.pool;
    execute(pool, "INSERT INTO users (_id) VALUES ('u')")
        .await
        .unwrap();
    // `columns` and `values` are further ones, each starting with a comma.
    let session = |number: u16, columns: &str, values: &str| {
        format!(
            "INSERT INTO sessions (token_hash, user_id, method, created_at, last_seen_at, \
             idle_expires_at, absolute_expires_at{columns}) VALUES \
             (sha256('{number}'), 'u', 'MagicLink', 0, 0, 10, 20{values})"
        )
    };
    for number in 0..200 {
        execute(pool, &session(number, "", "")).await.unwrap();
    }
    let (rows, ids, devices): (i64, i64, i64) = sqlx::query_as(
        "SELECT count(*), count(DISTINCT public_id), \
         count(device_browser) + count(device_os) + count(device_kind) FROM sessions",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!((rows, ids, devices), (200, 200, 0));
    let version: i16 =
        sqlx::query_scalar("SELECT uuid_extract_version(public_id) FROM sessions LIMIT 1")
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(version, 4, "a random UUID");

    let long = "x".repeat(33);
    for (sql, constraint) in [
        // An id that a session has is no other's, and none is without one.
        (
            session(
                300,
                ", public_id",
                ", (SELECT public_id FROM sessions LIMIT 1)",
            ),
            "sessions_public_id_key",
        ),
        (
            "UPDATE sessions SET public_id = (SELECT min(public_id::text)::uuid FROM sessions)"
                .to_string(),
            "sessions_public_id_key",
        ),
        // The texts of a device are short, and the kind is one of three.
        (
            session(300, ", device_browser", &format!(", '{long}'")),
            "sessions_device_browser_length",
        ),
        (
            session(300, ", device_os", &format!(", '{long}'")),
            "sessions_device_os_length",
        ),
        (
            session(300, ", device_kind", ", 'Watch'"),
            "sessions_device_kind_known",
        ),
        (
            session(300, ", device_kind", ", 'phone'"),
            "sessions_device_kind_known",
        ),
        (
            session(300, ", device_kind", ", ''"),
            "sessions_device_kind_known",
        ),
    ] {
        assert_eq!(refused_by(pool, &sql).await, constraint, "{sql}");
    }
    // None is without an id: Postgres names no constraint for a column that is NOT NULL, the
    // error is its `not_null_violation`.
    let without = execute(pool, &session(300, ", public_id", ", NULL")).await;
    let Err(sqlx::Error::Database(refused)) = without else {
        panic!("a session without an API id was stored");
    };
    assert_eq!(refused.code().as_deref(), Some("23502"), "{refused}");
    let longest = "x".repeat(32);
    for (number, columns, values) in [
        (
            300,
            ", device_browser, device_os, device_kind",
            ", 'Samsung Internet', 'ChromeOS', 'Desktop'".to_string(),
        ),
        (301, ", device_kind", ", 'Phone'".to_string()),
        (302, ", device_kind", ", 'Tablet'".to_string()),
        // Each column by itself, and a text the server of this migration does not write.
        (
            303,
            ", device_browser, device_os",
            format!(", '{longest}', '{longest}'"),
        ),
        (304, ", device_os", ", 'HarmonyOS'".to_string()),
        (
            305,
            ", device_browser, device_os, device_kind",
            ", NULL, NULL, NULL".to_string(),
        ),
    ] {
        execute(pool, &session(number, columns, &values))
            .await
            .unwrap();
    }
    drop(db);
    schema.drop().await;
}

/// The migration of the second factor beside the sessions: the key of an Authenticator-App,
/// the failures and the voiding of a link, the link of a login ceremony, the four new kinds
/// of notices, and the notice of a first second factor.
#[tokio::test]
async fn authenticator_apps_link_failures_bound_ceremonies_and_their_notices_keep_their_shape() {
    let Some(schema) = TestSchema::new().await else {
        return;
    };
    let db = schema.migrated(2).await;
    let pool = &db.pool;
    execute(
        pool,
        "INSERT INTO users (_id, email) VALUES ('u', 'u@example.org'), ('v', 'v@example.org')",
    )
    .await
    .unwrap();
    // `columns` and `values` are further ones, each starting with a comma.
    let secret = |user: &str, bytes: usize, columns: &str, values: &str| {
        format!(
            "INSERT INTO totp_secrets (user_id, secret, created_at{columns}) \
             VALUES ('{user}', decode(repeat('5a', {bytes}), 'hex'), 0{values})"
        )
    };
    execute(pool, &secret("u", 20, "", "")).await.unwrap();
    // As set up: not confirmed, no code accepted, no wrong one counted.
    let fresh: (Option<i64>, Option<i64>, i32, Option<i64>) = sqlx::query_as(
        "SELECT confirmed_at, last_used_step, failures, failures_since FROM totp_secrets",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(fresh, (None, None, 0, None));
    for (sql, constraint) in [
        // One per account, of an account that exists; the key is 20 bytes.
        (secret("u", 20, "", ""), "totp_secrets_user_id_key"),
        (secret("nobody", 20, "", ""), "totp_secrets_user_id_fkey"),
        (secret("v", 19, "", ""), "totp_secrets_secret_check"),
        (secret("v", 21, "", ""), "totp_secrets_secret_check"),
        // Failures are counted from 0, and exactly a count above 0 has its window's start.
        (
            secret("v", 20, ", failures, failures_since", ", -1, 1"),
            "totp_secrets_failures_check",
        ),
        (secret("v", 20, ", failures", ", 1"), "totp_secrets_check"),
        (
            secret("v", 20, ", failures_since", ", 1"),
            "totp_secrets_check",
        ),
        // A confirmed secret has the step of its confirming code, which so cannot log in.
        (
            secret("v", 20, ", confirmed_at", ", 1"),
            "totp_secrets_confirmed_with_its_step",
        ),
        (
            "UPDATE totp_secrets SET confirmed_at = 1 WHERE user_id = 'u'".to_string(),
            "totp_secrets_confirmed_with_its_step",
        ),
    ] {
        assert_eq!(refused_by(pool, &sql).await, constraint, "{sql}");
    }
    // Confirmed with its step: as the confirmation of a setup does it, and stored at once.
    let confirmed_and_counting = secret(
        "v",
        20,
        ", confirmed_at, last_used_step, failures, failures_since",
        ", 1, 60000000, 9, 2",
    );
    for sql in [
        "UPDATE totp_secrets SET confirmed_at = 1, last_used_step = 60000000 WHERE user_id = 'u'",
        confirmed_and_counting.as_str(),
    ] {
        execute(pool, sql).await.unwrap();
    }

    // A link starts without failures and is not void.
    let link_id: i64 = sqlx::query_scalar(
        "INSERT INTO magic_link_tokens (token_hash, email, redirect_to, requester, created_at, \
         expires_at) VALUES (decode(repeat('00', 32), 'hex'), 'u@example.org', '/ich', \
         decode(repeat('00', 32), 'hex'), 0, 10) RETURNING id",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    let link: (i32, Option<i64>) =
        sqlx::query_as("SELECT second_factor_failures, voided_at FROM magic_link_tokens")
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(link, (0, None));
    // A failure count is never negative. A voided link is expired by then (the expiry is what
    // a server from before obeys) and was not used; it stays so, and a used link is not voided.
    // One statement after the other on the one link, which expires at 10.
    let voided = "magic_link_tokens_voided_is_expired_and_unused";
    for (change, refused) in [
        (
            "second_factor_failures = -1",
            Some("magic_link_tokens_second_factor_failures_check"),
        ),
        ("voided_at = 3", Some(voided)),
        ("consumed_at = 2", None),
        ("voided_at = 3, expires_at = 3", Some(voided)),
        ("consumed_at = NULL", None),
        (
            "second_factor_failures = 5, voided_at = 3, expires_at = 3",
            None,
        ),
        ("consumed_at = 4", Some(voided)),
        ("expires_at = 4", Some(voided)),
        ("expires_at = 2", None),
    ] {
        let sql = format!("UPDATE magic_link_tokens SET {change}");
        match refused {
            Some(constraint) => assert_eq!(refused_by(pool, &sql).await, constraint, "{sql}"),
            None => execute(pool, &sql).await.unwrap(),
        }
    }

    // A login ceremony names the link it belongs to, or none; a deleted link takes its
    // ceremonies along and no other.
    let ceremony = |id: &str, link: &str| {
        format!(
            "INSERT INTO webauthn_ceremonies (_id, kind, user_id, magic_link_token_id, state, \
             created_at, expires_at) VALUES ('{id}', 'Authentication', 'u', {link}, '{{}}', 0, 1)"
        )
    };
    let sql = ceremony("unknown", &(link_id + 1).to_string());
    assert_eq!(
        refused_by(pool, &sql).await,
        "webauthn_ceremonies_magic_link_token_id_fkey"
    );
    for sql in [
        ceremony("bound", &link_id.to_string()),
        ceremony("unbound", "NULL"),
    ] {
        execute(pool, &sql).await.unwrap();
    }
    execute(pool, "DELETE FROM magic_link_tokens")
        .await
        .unwrap();
    let left: Vec<String> = sqlx::query_scalar("SELECT _id FROM webauthn_ceremonies")
        .fetch_all(pool)
        .await
        .unwrap();
    assert_eq!(left, ["unbound"]);

    // The new kinds of notices name nothing, by the CHECK migration 2 already had, and go to
    // the account's login email.
    for kind in [
        "TotpAdded",
        "TotpRemoved",
        "SecondFactorsRemoved",
        "TotpBlocked",
    ] {
        let sql = format!(
            "INSERT INTO account_notices (user_id, kind, detail, changed_at) \
             VALUES ('u', '{kind}', 'x', 0)"
        );
        assert_eq!(
            refused_by(pool, &sql).await,
            "account_notices_check1",
            "{sql}"
        );
        execute(pool, &sql.replace("'x'", "NULL")).await.unwrap();
    }
    // A notice is of no first second factor unless it says so (what a server from before the
    // migration writes), and only the addition of a passkey or of an app can be.
    let first: Vec<bool> = sqlx::query_scalar("SELECT first_second_factor FROM account_notices")
        .fetch_all(pool)
        .await
        .unwrap();
    assert_eq!(first, [false; 4]);
    for (kind, detail, refused) in [
        ("PasskeyAdded", "'Handy'", false),
        ("TotpAdded", "NULL", false),
        ("PasskeyRemoved", "'Handy'", true),
        ("TotpRemoved", "NULL", true),
        ("SecondFactorsRemoved", "NULL", true),
        ("TotpBlocked", "NULL", true),
    ] {
        let sql = format!(
            "INSERT INTO account_notices (user_id, kind, detail, changed_at, \
             first_second_factor) VALUES ('u', '{kind}', {detail}, 0, true)"
        );
        if refused {
            assert_eq!(
                refused_by(pool, &sql).await,
                "account_notices_first_second_factor_is_an_addition",
                "{sql}"
            );
        } else {
            execute(pool, &sql).await.unwrap();
        }
    }
    let sql = "INSERT INTO account_notices (user_id, kind, to_email, changed_at, \
               first_second_factor) VALUES ('u', 'LoginEmailChanged', 'a@example.org', 0, true)";
    assert_eq!(
        refused_by(pool, sql).await,
        "account_notices_first_second_factor_is_an_addition"
    );

    // A deleted user takes its Authenticator-App and its notices along.
    execute(pool, "DELETE FROM users WHERE _id = 'u'")
        .await
        .unwrap();
    let left: (Vec<String>, i64) = sqlx::query_as(
        "SELECT ARRAY(SELECT user_id FROM totp_secrets), (SELECT count(*) FROM account_notices)",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(left, (vec!["v".to_string()], 0));
    drop(db);
    schema.drop().await;
}

/// `has_second_factor`, the one definition of it: a passkey, or an Authenticator-App that a
/// code confirmed. One that is set up but not confirmed is none.
#[tokio::test]
async fn an_account_has_a_second_factor_with_a_passkey_or_a_confirmed_authenticator_app() {
    let Some(schema) = TestSchema::new().await else {
        return;
    };
    let db = schema.migrated(2).await;
    let pool = &db.pool;
    for sql in [
        "INSERT INTO users (_id) VALUES ('none'), ('passkey'), ('unconfirmed'), ('confirmed'), \
         ('both')",
        "INSERT INTO webauthn_credentials (_id, user_id, credential_id, passkey, name, created_at) \
         VALUES ('c1', 'passkey', decode(repeat('01', 16), 'hex'), '{}', 'Handy', 0), \
         ('c2', 'both', decode(repeat('01', 16), 'hex'), '{}', 'Handy', 0)",
        "INSERT INTO totp_secrets (user_id, secret, created_at, confirmed_at, last_used_step) \
         VALUES ('unconfirmed', decode(repeat('5a', 20), 'hex'), 0, NULL, NULL), \
         ('confirmed', decode(repeat('5a', 20), 'hex'), 0, 1, 1), \
         ('both', decode(repeat('5a', 20), 'hex'), 0, 1, 1)",
    ] {
        execute(pool, sql).await.unwrap();
    }
    let with_one = || async {
        let with_one: Vec<String> =
            sqlx::query_scalar("SELECT _id FROM users WHERE has_second_factor(_id) ORDER BY _id")
                .fetch_all(pool)
                .await
                .unwrap();
        with_one
    };
    assert_eq!(with_one().await, ["both", "confirmed", "passkey"]);
    let without: Vec<String> =
        sqlx::query_scalar("SELECT _id FROM users WHERE NOT has_second_factor(_id) ORDER BY _id")
            .fetch_all(pool)
            .await
            .unwrap();
    assert_eq!(without, ["none", "unconfirmed"]);
    // An account that does not exist has none; no account at all is no answer.
    let (nobody, null): (Option<bool>, Option<bool>) =
        sqlx::query_as("SELECT has_second_factor('nobody'), has_second_factor(NULL)")
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!((nobody, null), (Some(false), None));
    // The confirming code makes it one; the last factor removed, there is none.
    for sql in [
        "UPDATE totp_secrets SET confirmed_at = 2, last_used_step = 2 \
         WHERE user_id = 'unconfirmed'",
        "DELETE FROM webauthn_credentials WHERE user_id = 'passkey'",
        "DELETE FROM webauthn_credentials WHERE user_id = 'both'",
        "DELETE FROM totp_secrets WHERE user_id = 'confirmed'",
    ] {
        execute(pool, sql).await.unwrap();
    }
    assert_eq!(with_one().await, ["both", "unconfirmed"]);
    drop(db);
    schema.drop().await;
}

/// `session_is_login`, the one definition of it: a live session that proved a second factor,
/// or is of the dev login, or whose account has none to prove. A session that proved none is
/// no login while its account has a second factor, whatever its method; one that ended is no
/// login whatever it proved.
#[tokio::test]
async fn a_session_is_a_login_if_it_is_live_and_proved_what_its_account_asks_for() {
    let Some(schema) = TestSchema::new().await else {
        return;
    };
    let db = schema.migrated(2).await;
    let pool = &db.pool;
    // Every kind of row, for an account without a second factor and for one with a passkey:
    // the label is the token's text.
    let session =
        |label: &str, user: &str, method: &str, factor: &str, ends: i64, revoked: &str| {
            format!(
            "INSERT INTO sessions (token_hash, user_id, method, second_factor, second_factor_at, \
             credential_id, created_at, last_seen_at, idle_expires_at, absolute_expires_at, \
             revoked_at) VALUES (sha256('{user} {label}'), '{user}', '{method}', {factor}, \
             CASE WHEN {factor} IS NULL THEN NULL ELSE 0 END, \
             CASE WHEN '{method}' = 'Passkey' THEN (SELECT _id FROM webauthn_credentials \
                 WHERE user_id = '{user}') END, 0, 0, {ends}, 10000, {revoked})"
        )
        };
    let mut statements = vec![
        "INSERT INTO users (_id) VALUES ('none'), ('passkey')".to_string(),
        "INSERT INTO webauthn_credentials (_id, user_id, credential_id, passkey, name, \
         created_at) VALUES ('c0', 'none', decode(repeat('01', 16), 'hex'), '{}', 'Handy', 0), \
         ('c1', 'passkey', decode(repeat('01', 16), 'hex'), '{}', 'Handy', 0)"
            .to_string(),
    ];
    for user in ["none", "passkey"] {
        statements.extend([
            session("link", user, "MagicLink", "NULL", 2000, "NULL"),
            session("passkey alone", user, "Passkey", "NULL", 2000, "NULL"),
            session("dev", user, "Dev", "NULL", 2000, "NULL"),
            session(
                "link and passkey",
                user,
                "MagicLink",
                "'Passkey'",
                2000,
                "NULL",
            ),
            session("link and code", user, "MagicLink", "'Totp'", 2000, "NULL"),
            session("expired", user, "MagicLink", "'Totp'", 1000, "NULL"),
            session("revoked", user, "MagicLink", "'Totp'", 2000, "500"),
        ]);
    }
    // The account 'none' has no second factor: its passkey was only there for the row of a
    // login by passkey alone to name.
    statements.push("DELETE FROM webauthn_credentials WHERE user_id = 'none'".to_string());
    for sql in &statements {
        execute(pool, sql).await.unwrap();
    }
    let logins = |now: i64| async move {
        let labels: Vec<String> = sqlx::query_scalar(
            "SELECT s.user_id || ': ' || s.method::text || coalesce(' + ' || s.second_factor::text, '') \
             FROM sessions s WHERE session_is_login(s, $1) ORDER BY s.id",
        )
        .bind(now)
        .fetch_all(pool)
        .await
        .unwrap();
        labels
    };
    assert_eq!(
        logins(1000).await,
        [
            "none: MagicLink",
            "none: Passkey",
            "none: Dev",
            "none: MagicLink + Passkey",
            "none: MagicLink + Totp",
            "passkey: Dev",
            "passkey: MagicLink + Passkey",
            "passkey: MagicLink + Totp",
        ]
    );
    // What is live is what `session_live` says, for every row.
    let disagree: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM sessions s \
         WHERE session_is_login(s, 1000) AND NOT session_live(s, 1000)",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(disagree, 0);
    assert!(logins(2000).await.is_empty(), "every session has ended");
    // An Authenticator-App counts as the passkey does, once a code confirmed it.
    for (sql, expected) in [
        (
            "INSERT INTO totp_secrets (user_id, secret, created_at) \
             VALUES ('none', decode(repeat('5a', 20), 'hex'), 0)",
            5,
        ),
        (
            "UPDATE totp_secrets SET confirmed_at = 1, last_used_step = 1",
            3,
        ),
    ] {
        execute(pool, sql).await.unwrap();
        let of_none = logins(1000)
            .await
            .iter()
            .filter(|label| label.starts_with("none"))
            .count();
        assert_eq!(of_none, expected, "{sql}");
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

/// What the server from before the second factor (release `3fff8c39`) does with rows that
/// only a server after it makes: a session that proved a second factor, one with the device
/// of its login and one without, a voided link, a login ceremony bound to its link. Its
/// statements are kept here word for word (`auth/store.rs` of that release:
/// `session_by_token_hash`, `start_session`, `revoke_session`, `inspect_magic_link`,
/// `login_with_magic_link`, `take_ceremony`, `purge_auth`), because the server's own change
/// with the second factor. None of them may notice the new columns, and a voided link is one
/// it refuses too. A session it makes itself names none of the new columns: the row gets an
/// API id all the same, and no device. The four new kinds of notices are the one thing it
/// cannot read, as their migration says.
#[tokio::test]
async fn the_server_from_before_the_second_factor_still_works_on_the_new_schema() {
    use backend::auth::store::CeremonyKind;
    use backend::types::SessionMethod;
    let Some(schema) = TestSchema::new().await else {
        return;
    };
    let db = schema.migrated(2).await;
    let pool = &db.pool;
    let now = 100_i64;
    for sql in [
        "INSERT INTO users (_id, email) VALUES ('u', 'u@example.org')",
        "INSERT INTO sessions (token_hash, user_id, method, second_factor, second_factor_at, \
         created_at, last_seen_at, idle_expires_at, absolute_expires_at, device_browser, \
         device_os, device_kind) VALUES \
         (decode(repeat('01', 32), 'hex'), 'u', 'MagicLink', 'Totp', 5, 5, 5, 500, 900, \
         'Firefox', 'Linux', 'Desktop'), \
         (decode(repeat('04', 32), 'hex'), 'u', 'MagicLink', 'Totp', 5, 5, 5, 500, 900, \
         NULL, NULL, NULL)",
        "INSERT INTO totp_secrets (user_id, secret, created_at, confirmed_at, last_used_step) \
         VALUES ('u', decode(repeat('5a', 20), 'hex'), 0, 1, 1)",
        // Voided at 50 after five wrong proofs, which also moved its expiry there from 600;
        // and a link in use, with the ceremony of its second step.
        "INSERT INTO magic_link_tokens (token_hash, email, redirect_to, requester, created_at, \
         expires_at, second_factor_failures, voided_at) VALUES \
         (decode(repeat('02', 32), 'hex'), 'u@example.org', '/ich', \
         decode(repeat('00', 32), 'hex'), 0, 50, 5, 50), \
         (decode(repeat('03', 32), 'hex'), 'u@example.org', '/ich', \
         decode(repeat('00', 32), 'hex'), 60, 660, 1, NULL)",
        "INSERT INTO webauthn_ceremonies (_id, kind, user_id, magic_link_token_id, state, \
         created_at, expires_at) SELECT ceremony._id, 'Authentication', 'u', t.id, '{}', 60, 420 \
         FROM magic_link_tokens t, (VALUES ('taken'), ('purged')) AS ceremony (_id) \
         WHERE t.voided_at IS NULL",
    ] {
        execute(pool, sql).await.unwrap();
    }

    // Its login: the row it writes names none of the columns it does not know.
    let own_session: i64 = sqlx::query_scalar(
        r#"
        INSERT INTO sessions (token_hash, user_id, method, credential_id, created_at,
            last_seen_at, idle_expires_at, absolute_expires_at)
        VALUES ($1, $2, $3, $4, $5, $5, $6, $7)
        RETURNING id
        "#,
    )
    .bind(&[5_u8; 32][..])
    .bind("u")
    .bind(SessionMethod::MagicLink)
    .bind(None::<String>)
    .bind(5_i64)
    .bind(500_i64)
    .bind(900_i64)
    .fetch_one(pool)
    .await
    .unwrap();
    let (ids, own_has_a_device): (i64, bool) = sqlx::query_as(
        "SELECT (SELECT count(DISTINCT public_id) FROM sessions), \
         num_nonnulls(device_browser, device_os, device_kind) > 0 FROM sessions WHERE id = $1",
    )
    .bind(own_session)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!((ids, own_has_a_device), (3, false));

    // A request with the session's cookie: live, and slid. The same for a session with a
    // device, for one without, and for its own.
    for token in [1_u8, 4, 5] {
        let session: Option<(i64, String, i64, SessionMethod, Option<i64>)> = sqlx::query_as(
            r#"
            SELECT s.id, s.user_id, s.created_at, s.method AS "method: SessionMethod",
                slide_session(s.id, $2, $3, $4) AS "expires_at?"
            FROM sessions s
            WHERE s.token_hash = $1 AND session_live(s, $2)
            "#,
        )
        .bind(&[token; 32][..])
        .bind(now)
        .bind(1000_i64)
        .bind(now - 60)
        .fetch_optional(pool)
        .await
        .unwrap();
        let (_, user_id, created_at, method, expires_at) = session.unwrap();
        assert_eq!(
            (user_id.as_str(), created_at, method, expires_at),
            ("u", 5, SessionMethod::MagicLink, Some(900)),
            "{token}"
        );
    }
    // Its logout of its own session.
    let ended =
        sqlx::query("UPDATE sessions SET revoked_at = $2 WHERE id = $1 AND revoked_at IS NULL")
            .bind(own_session)
            .bind(now)
            .execute(pool)
            .await
            .unwrap()
            .rows_affected();
    assert_eq!(ended, 1);

    // The voided link: its page says "expired" (`expires_at <= now`), and its use finds no row.
    let inspected: (String, Option<i64>, i64, bool, bool) = sqlx::query_as(
        r#"
            SELECT t.email, t.consumed_at, t.expires_at,
                EXISTS (SELECT FROM users u WHERE u.email = t.email) AS "account_exists!",
                login_needs_board(t.email) AS "needs_board!"
            FROM magic_link_tokens t WHERE t.token_hash = $1
            "#,
    )
    .bind(&[2_u8; 32][..])
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(
        inspected,
        ("u@example.org".to_string(), None, 50, true, false)
    );
    assert!(inspected.2 <= now);
    let used: Option<(String, String)> = sqlx::query_as(
        r#"
            UPDATE magic_link_tokens SET consumed_at = $2
            WHERE token_hash = $1 AND consumed_at IS NULL AND expires_at > $2
            RETURNING email, redirect_to
            "#,
    )
    .bind(&[2_u8; 32][..])
    .bind(now)
    .fetch_optional(pool)
    .await
    .unwrap();
    assert_eq!(used, None);

    // A ceremony bound to a link is a login ceremony to it like any other.
    let taken: Option<(CeremonyKind, Option<String>, serde_json::Value, i64)> = sqlx::query_as(
        r#"
            DELETE FROM webauthn_ceremonies
            WHERE _id = $1 AND expires_at > $2 AND session_id IS NOT DISTINCT FROM $3
            RETURNING kind AS "kind: CeremonyKind", user_id, state, created_at
            "#,
    )
    .bind("taken")
    .bind(now)
    .bind(None::<i64>)
    .fetch_optional(pool)
    .await
    .unwrap();
    assert_eq!(
        taken,
        Some((
            CeremonyKind::Authentication,
            Some("u".to_string()),
            serde_json::json!({}),
            60
        ))
    );

    // Its hourly purge: the links go, with the ceremony that is still bound to one of them,
    // and the session once it has ended long enough.
    let links = sqlx::query("DELETE FROM magic_link_tokens WHERE created_at < $1")
        .bind(1000_i64)
        .execute(pool)
        .await
        .unwrap()
        .rows_affected();
    let sessions =
        sqlx::query("DELETE FROM sessions WHERE LEAST(idle_expires_at, revoked_at) < $1")
            .bind(1000_i64)
            .execute(pool)
            .await
            .unwrap()
            .rows_affected();
    let ceremonies: i64 = sqlx::query_scalar("SELECT count(*) FROM webauthn_ceremonies")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!((links, sessions, ceremonies), (2, 3, 0));
    drop(db);
    schema.drop().await;
}

/// deployment/README.md "The own login", going back: the rows of the migrations an older image
/// does not know are parked, that image (whose migrator knows only the ones before) starts on
/// the database, and forward again the parked rows make the full migrator a no-op. Once for
/// every older image there is: the one from before the own login knows only 0001, each later
/// one a migration more.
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
    let files = migration_files();
    let versions: Vec<i64> = MIGRATOR.iter().map(|migration| migration.version).collect();
    assert_eq!(versions, (1..=files.len() as i64).collect::<Vec<_>>());
    // The checksum sqlx keeps is the SHA-384 of the file as it is: the rollout compares a
    // release's migration files with the parked rows by `sha384sum`.
    for (version, file) in versions.iter().zip(&files) {
        use sha2::{Digest, Sha384};
        let name = file.file_name().unwrap().to_str().unwrap();
        assert!(name.starts_with(&format!("{version:04}_")), "{name}");
        let checksum: Vec<u8> =
            sqlx::query_scalar("SELECT checksum FROM _sqlx_migrations WHERE version = $1")
                .bind(version)
                .fetch_one(pool)
                .await
                .unwrap();
        let file = std::fs::read(file).unwrap();
        assert_eq!(checksum, Sha384::digest(&file).to_vec(), "{name}");
    }

    for known in 1..files.len() {
        let unknown = &versions[known..];
        // The older image refuses a database with a migration it does not know.
        let old = older_migrator(known).await;
        // On a connection of its own: sqlx returns this error with its migration lock still
        // held by the session (the old server exits on it, which ends the session).
        let mut refused_on = schema.connection().await;
        let refused = old.run(&mut refused_on).await.unwrap_err();
        assert!(
            matches!(
                refused,
                sqlx::migrate::MigrateError::VersionMissing(version) if version == unknown[0]
            ),
            "{refused}"
        );
        refused_on.close().await.unwrap();

        // Parked: the rows are copied away and deleted.
        let rows = || async {
            let rows: Vec<(i64, String, Vec<u8>, String)> = sqlx::query_as(
                "SELECT version, description, checksum, t::text FROM _sqlx_migrations t \
                 WHERE version >= $1 ORDER BY version",
            )
            .bind(unknown[0])
            .fetch_all(pool)
            .await
            .unwrap();
            rows
        };
        let parked = rows().await;
        let parked_versions: Vec<i64> = parked.iter().map(|row| row.0).collect();
        assert_eq!(parked_versions, unknown);
        for sql in [
            "CREATE TABLE parked AS SELECT * FROM _sqlx_migrations WHERE version >= ",
            "DELETE FROM _sqlx_migrations WHERE version >= ",
        ] {
            execute(pool, &format!("{sql}{}", unknown[0]))
                .await
                .unwrap();
        }
        old.run(pool).await.unwrap();
        // The older server works on it; the rows of the own login stay untouched.
        db.create_user(&format!("during-rollback-to-{known}"))
            .await
            .unwrap();
        assert!(db.get_user("u").await.unwrap().is_some());

        // Forward again: exactly the parked rows back, and the full migrator has nothing to do.
        execute(
            pool,
            "INSERT INTO _sqlx_migrations SELECT * FROM parked ORDER BY version",
        )
        .await
        .unwrap();
        execute(pool, "DROP TABLE parked").await.unwrap();
        MIGRATOR.run(pool).await.unwrap();
        assert_eq!(rows().await, parked);
    }
    let email: Option<String> = sqlx::query_scalar("SELECT email FROM users WHERE _id = 'u'")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(email.as_deref(), Some("u@example.org"));
    drop(db);
    schema.drop().await;
}

/// The statements that delete by time or by a parent row find their rows by an index: the
/// hourly purges, the cascades from a deleted user, a purged session or a purged link to their
/// ceremonies, the sessions of a deleted passkey, and the members whose contact address is a
/// folded login email. Asked with sequential scans off, so the plan shows whether an index fits the
/// statement at all (on a few rows the planner would scan either way).
///
/// `sessions` has rows and statistics here, as in production: 20 accounts with 50 sessions
/// each. Of an empty table the planner knows nothing but the width of a row, and two indexes
/// that both fit a statement cost it the same but for that guess: the token's and the one of
/// an account's live sessions for the lookup of a request's session, the API id's and that
/// same one for the ending of a login by its API id.
///
/// And the statements that ask `session_is_login` of many requests or of many rows: the
/// lookup of a request's session, the ending of an account's sessions that are no login, the
/// list of an account's logins and the ending of one of them by its API id. The planner
/// writes the function's body into them (it is not STRICT), so they keep their indexes and
/// no plan calls the function row by row.
#[tokio::test]
async fn deletes_by_time_and_by_parent_have_their_indexes() {
    let Some(schema) = TestSchema::new().await else {
        return;
    };
    let db = schema.migrated(1).await;
    for sql in [
        "INSERT INTO users (_id) \
         SELECT CASE WHEN account = 0 THEN 'u' ELSE 'v' || account END \
         FROM generate_series(0, 19) AS account",
        "INSERT INTO sessions (token_hash, user_id, method, created_at, last_seen_at, \
             idle_expires_at, absolute_expires_at, revoked_at) \
         SELECT sha256((account || ' ' || session)::bytea), \
             CASE WHEN account = 0 THEN 'u' ELSE 'v' || account END, 'MagicLink', 0, session, \
             1000 + session, 2000, CASE WHEN session % 5 = 0 THEN 500 END \
         FROM generate_series(0, 19) AS account, generate_series(1, 50) AS session",
        "ANALYZE sessions",
    ] {
        execute(&db.pool, sql).await.unwrap();
    }
    drop(db);
    let mut connection = schema.connection().await;
    sqlx::query("SET enable_seqscan = off")
        .execute(&mut connection)
        .await
        .unwrap();
    for (statement, index) in [
        (
            "DELETE FROM sessions WHERE id IN (SELECT id FROM sessions \
             WHERE LEAST(idle_expires_at, revoked_at) < 1 FOR UPDATE SKIP LOCKED)",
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
            "DELETE FROM webauthn_ceremonies WHERE magic_link_token_id = 1",
            "webauthn_ceremonies_magic_link_token",
        ),
        (
            "SELECT FROM members WHERE fold_login_email(email) = 'a@example.org'",
            "members_folded_email",
        ),
        (
            "SELECT s.id FROM sessions s WHERE s.token_hash = '\\x00' AND session_is_login(s, 1)",
            "sessions_token_hash_key",
        ),
        (
            "UPDATE sessions s SET revoked_at = 1 \
             WHERE s.user_id = 'u' AND session_live(s, 1) AND NOT session_is_login(s, 1)",
            "sessions_user_live",
        ),
        // `DB::sessions_of` as it is sent, with literals for its parameters.
        (
            "SELECT listed.id, listed.public_id, listed.created_at, listed.last_seen_at, \
                 listed.method, listed.second_factor, listed.device_browser, listed.device_os, \
                 listed.device_kind \
             FROM ( \
                 SELECT s.id, s.public_id, s.created_at, s.last_seen_at, s.method, \
                     s.second_factor, s.device_browser, s.device_os, s.device_kind \
                 FROM sessions s \
                 WHERE s.user_id = 'u' AND session_is_login(s, 1) \
                 ORDER BY (s.id = 1) DESC, s.last_seen_at DESC, s.created_at DESC, s.id DESC \
                 LIMIT 100 \
             ) listed \
             ORDER BY listed.last_seen_at DESC, listed.created_at DESC, listed.id DESC",
            "sessions_user_live",
        ),
        (
            "UPDATE sessions s SET revoked_at = 1 \
             WHERE s.public_id = '0b6f1c1e-3c55-4e0a-9d4b-6a4f1f0c2a11' AND s.user_id = 'u' \
             AND session_is_login(s, 1) RETURNING s.id",
            "sessions_public_id_key",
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
        assert!(!plan.contains("session_is_login("), "{statement}:\n{plan}");
    }
    connection.close().await.unwrap();
    schema.drop().await;
}
