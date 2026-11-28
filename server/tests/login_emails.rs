//! `import-login-emails` (`migrate::login_emails`) against a real Postgres, a database per
//! test (`migrate_support`, as `migrator.rs`), fed with a generated Interossea dump of the
//! production shape: every rule and collision, folding, a second run, the refusals, the
//! check before migration 2, and that the output names no id and no address.

#![cfg(feature = "mongo-source")]
#![forbid(unsafe_code)]

mod drop_guard;
mod migrate_support;

use backend::db::DB;
use backend::migrate::login_emails::{run, Failure, Mode, Options, Report};
use backend::migrate::reader::{write_collection, SourceError};
use bson::{doc, Document};
use migrate_support::TestDb;
use sqlx::migrate::Migrator;
use sqlx::Connection;
use std::path::Path;
use std::process::Command;

const MARKER: &str = "qxmarkerzq";

fn id(name: &str) -> String {
    format!("{MARKER}{name}")
}

fn address(local: &str) -> String {
    format!("{local}.{MARKER}@example.org")
}

/// The Interossea accounts: (id, email as stored there).
fn interossea() -> Vec<(String, String)> {
    vec![
        (id("u1"), address("Anna").to_uppercase()),
        (id("u2"), address("bob")),
        (id("u3"), format!(" {}", address("dup"))),
        (id("u4"), address("DUP")),
        (id("u5"), String::new()),
        (id("orphan"), address("orphan")),
        (id("u7"), address("taken")),
        (id("u14"), address("other")),
        (id("u15"), address("Same")),
        (id("u16"), address("held")),
    ]
}

fn dump_documents() -> Vec<Document> {
    interossea()
        .into_iter()
        .map(|(id, email)| {
            doc! {"_id": id, "admin": false, "email": email, "time": 1_i64,
            "webauthnEnabled": false, "totpEnabled": false}
        })
        .collect()
}

fn write_dump(dir: &Path, documents: &[Document]) {
    write_collection(&dir.join("interossea"), "users", documents).unwrap();
}

/// (id, users.email already set, contact email, capabilities, approved).
type V1User = (String, Option<String>, Option<String>, bool, bool);

/// The v1 side.
fn v1_users() -> Vec<V1User> {
    vec![
        (id("u1"), None, Some(address("anna")), false, true),
        (id("u2"), None, Some(address("bobby")), false, true),
        (id("u3"), None, None, false, false),
        (id("u4"), None, None, false, false),
        (id("u5"), None, Some(address("fallback")), false, true),
        (id("u7"), None, None, true, false),
        (id("u8"), None, Some(address("Taken")), false, false),
        (id("u9"), None, Some(address("shared")), false, true),
        (id("u10"), None, Some(address("SHARED")), false, false),
        (id("u11"), None, Some(address("eve")), false, false),
        (id("u12"), None, None, true, false),
        (
            id("u13"),
            None,
            Some("not an address".to_string()),
            false,
            false,
        ),
        (id("u14"), Some(address("kept")), None, false, false),
        (id("u15"), Some(address("same")), None, false, false),
        (id("u16"), None, None, false, false),
        (id("u17"), Some(address("held")), None, false, false),
    ]
}

async fn insert_v1_users(db: &DB) {
    for (user, existing, contact, capabilities, approved) in v1_users() {
        let capabilities: Vec<&str> = if capabilities {
            vec!["GetUsers"]
        } else {
            vec![]
        };
        sqlx::query(
            "INSERT INTO users (_id, email, capabilities) VALUES ($1, $2, $3::user_capability[])",
        )
        .bind(&user)
        .bind(existing)
        .bind(capabilities)
        .execute(&db.pool)
        .await
        .unwrap();
        if let Some(contact) = contact {
            sqlx::query(
                "INSERT INTO members (user_id, member_type, natural_person, address_street, \
                 address_number, address_zip, address_city, address_country, email, start_time_ms, \
                 status, approved_charter, approved_privacy, above_18, honorary) \
                 VALUES ($1, 'Active', true, 'S', '1', '86150', 'Augsburg', 'DE', $2, 1, \
                 $3::membership_status, true, true, true, false)",
            )
            .bind(&user)
            .bind(contact)
            .bind(if approved { "Approved" } else { "Pending" })
            .execute(&db.pool)
            .await
            .unwrap();
        }
    }
}

fn options(mode: Mode, dump: &Path, expected: u64) -> Options {
    Options {
        mode,
        dump_dir: dump.to_path_buf(),
        expected_interossea_users: expected,
    }
}

async fn logins(db: &DB) -> Vec<(String, Option<String>, bool)> {
    sqlx::query_as::<_, (String, Option<String>, bool)>(
        "SELECT _id, email, email_verified_at IS NOT NULL FROM users ORDER BY _id",
    )
    .fetch_all(&db.pool)
    .await
    .unwrap()
}

/// The prepared database: schema, the v1 users, and the dump. `None` without a server.
async fn prepared() -> Option<(TestDb, DB, tempfile::TempDir)> {
    let test = TestDb::new().await?;
    let db = DB::connect(&test.url).await.unwrap();
    db.migrate().await.unwrap();
    insert_v1_users(&db).await;
    let dump = tempfile::tempdir().unwrap();
    write_dump(dump.path(), &dump_documents());
    Some((test, db, dump))
}

#[tokio::test]
async fn every_rule_on_the_production_shape() {
    let Some((test, db, dump)) = prepared().await else {
        return;
    };
    let before = chrono::Utc::now().timestamp_millis();
    let report = run(&options(Mode::Import, dump.path(), 10), &test.url)
        .await
        .unwrap();
    let expected = Report {
        mode: Mode::Import,
        interossea_read: 10,
        interossea_expected: 10,
        interossea_without_user: 1,
        users: 16,
        rule1: 8,
        rule1_written: 3,
        rule1_unchanged: 1,
        login_differs_from_contact: 1,
        rule2: 4,
        rule2_written: 1,
        rule2_unchanged: 0,
        no_source: 2,
        duplicate_login_email: 2,
        login_email_taken: 1,
        contact_email_taken: 1,
        duplicate_contact_email: 2,
        unusable_email: 2,
        kept_existing_differs: 1,
        without_login_email: 9,
        without_login_email_with_capabilities: 1,
        without_login_email_approved: 2,
    };
    assert_eq!(report, expected);
    assert!(report
        .render()
        .ends_with("LOGIN EMAILS VERIFIED written=4\n"));
    let stored = logins(&db).await;
    let get = |name: &str| stored.iter().find(|row| row.0 == id(name)).unwrap().clone();
    // Rule 1, folded by Postgres, verified; the login stays what they always used.
    assert_eq!(get("u1"), (id("u1"), Some(address("anna")), true));
    assert_eq!(get("u2"), (id("u2"), Some(address("bob")), true));
    // Rule 1 beats rule 2 for the same address.
    assert_eq!(get("u7"), (id("u7"), Some(address("taken")), true));
    assert_eq!(get("u8").1, None);
    // Rule 2: unverified.
    assert_eq!(get("u11"), (id("u11"), Some(address("eve")), false));
    // Nothing guessed for the rest; what was set stays.
    for name in ["u3", "u4", "u5", "u9", "u10", "u12", "u13", "u16"] {
        assert_eq!(get(name).1, None, "{name}");
    }
    assert_eq!(get("u14").1, Some(address("kept")));
    assert_eq!(get("u15").1, Some(address("same")));
    assert_eq!(get("u17").1, Some(address("held")));
    let verified_at: i64 = sqlx::query_scalar("SELECT email_verified_at FROM users WHERE _id = $1")
        .bind(id("u1"))
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert!(verified_at >= before);

    // A second run writes nothing.
    let again = run(&options(Mode::Import, dump.path(), 10), &test.url)
        .await
        .unwrap();
    assert_eq!(again.written(), 0);
    assert_eq!((again.rule1_unchanged, again.rule2_unchanged), (4, 1));
    assert!(again
        .render()
        .ends_with("LOGIN EMAILS VERIFIED written=0\n"));
    assert_eq!(logins(&db).await, stored);
    db.pool.close().await;
    test.drop().await;
}

#[tokio::test]
async fn refusals_come_before_any_write() {
    let Some((test, db, dump)) = prepared().await else {
        return;
    };
    let untouched = logins(&db).await;
    let failure = run(&options(Mode::Import, dump.path(), 11), &test.url)
        .await
        .unwrap_err();
    assert!(
        matches!(
            failure,
            Failure::CountMismatch {
                read: 10,
                expected: 11
            }
        ),
        "{failure}"
    );
    // A broken account in the dump.
    let mut documents = dump_documents();
    documents[1].insert("email", 7_i32);
    documents[2].remove("_id");
    let broken = tempfile::tempdir().unwrap();
    write_dump(broken.path(), &documents);
    let failure = run(&options(Mode::Import, broken.path(), 10), &test.url)
        .await
        .unwrap_err();
    assert!(
        matches!(failure, Failure::Unreadable { count: 2 }),
        "{failure}"
    );
    // No users collection, no Interossea database at all.
    let empty = tempfile::tempdir().unwrap();
    std::fs::create_dir(empty.path().join("interossea")).unwrap();
    let failure = run(&options(Mode::Import, empty.path(), 0), &test.url)
        .await
        .unwrap_err();
    assert!(
        matches!(failure, Failure::Source(SourceError::CollectionMissing(_))),
        "{failure}"
    );
    let nothing = tempfile::tempdir().unwrap();
    let failure = run(&options(Mode::Check, nothing.path(), 0), &test.url)
        .await
        .unwrap_err();
    assert!(
        matches!(failure, Failure::Source(SourceError::DatabaseDirMissing(_))),
        "{failure}"
    );
    assert_eq!(logins(&db).await, untouched);
    db.pool.close().await;
    test.drop().await;
}

#[tokio::test]
async fn check_writes_nothing_and_works_before_migration_2() {
    let Some(test) = TestDb::new().await else {
        return;
    };
    // The database as the Postgres cutover leaves it: migration 1 only.
    let old_dir = tempfile::tempdir().unwrap();
    std::fs::copy(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/migrations-sql/0001_initial.sql"
        ),
        old_dir.path().join("0001_initial.sql"),
    )
    .unwrap();
    let mut connection = test.connect().await;
    Migrator::new(old_dir.path())
        .await
        .unwrap()
        .run(&mut connection)
        .await
        .unwrap();
    for (user, _, contact, _, _) in v1_users() {
        sqlx::query("INSERT INTO users (_id) VALUES ($1)")
            .bind(&user)
            .execute(&mut connection)
            .await
            .unwrap();
        if let Some(contact) = contact {
            sqlx::query(
                "INSERT INTO members (user_id, member_type, natural_person, address_street, \
                 address_number, address_zip, address_city, address_country, email, start_time_ms, \
                 approved_charter, approved_privacy, above_18, honorary) \
                 VALUES ($1, 'Active', true, 'S', '1', '86150', 'Augsburg', 'DE', $2, 1, true, \
                 true, true, false)",
            )
            .bind(&user)
            .bind(contact)
            .execute(&mut connection)
            .await
            .unwrap();
        }
    }
    let dump = tempfile::tempdir().unwrap();
    write_dump(dump.path(), &dump_documents());
    let report = run(&options(Mode::Check, dump.path(), 10), &test.url)
        .await
        .unwrap();
    assert_eq!(report.mode, Mode::Check);
    // Without users.email nobody keeps an address, so u14, u15 and u16 would get theirs.
    assert_eq!(
        (
            report.rule1_written,
            report.rule1_unchanged,
            report.kept_existing_differs,
            report.login_email_taken
        ),
        (6, 0, 0, 0)
    );
    // Folded as the server folds: "shared" and "SHARED" are one address.
    assert_eq!(report.duplicate_contact_email, 2);
    assert!(report
        .render()
        .ends_with("LOGIN EMAILS CHECKED (nothing written)\n"));
    // The fold function the check made for itself went with its transaction.
    let fold_function: bool =
        sqlx::query_scalar("SELECT to_regprocedure('fold_login_email(text)') IS NOT NULL")
            .fetch_one(&mut connection)
            .await
            .unwrap();
    assert!(!fold_function);
    let versions: Vec<i64> =
        sqlx::query_scalar("SELECT version FROM _sqlx_migrations ORDER BY version")
            .fetch_all(&mut connection)
            .await
            .unwrap();
    assert_eq!(versions, [1], "check does not migrate");
    let email_column: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM information_schema.columns WHERE table_name = 'users' AND column_name = 'email')",
    )
    .fetch_one(&mut connection)
    .await
    .unwrap();
    assert!(!email_column);
    connection.close().await.unwrap();
    test.drop().await;
}

#[tokio::test]
async fn check_reports_what_import_then_writes() {
    let Some((test, db, dump)) = prepared().await else {
        return;
    };
    let check = run(&options(Mode::Check, dump.path(), 10), &test.url)
        .await
        .unwrap();
    let untouched = logins(&db).await;
    assert!(untouched.iter().filter(|row| row.1.is_some()).count() == 3);
    let import = run(&options(Mode::Import, dump.path(), 10), &test.url)
        .await
        .unwrap();
    assert_eq!(
        Report {
            mode: Mode::Import,
            ..check
        },
        import
    );
    db.pool.close().await;
    test.drop().await;
}

/// The binary: exit codes, and its whole output (stdout and stderr) searched for every id and
/// address of the fixture, as stored and as folded.
#[tokio::test]
async fn the_binary_prints_no_id_and_no_address_and_exits_by_its_result() {
    let Some((test, db, dump)) = prepared().await else {
        return;
    };
    let binary = env!("CARGO_BIN_EXE_import-login-emails");
    let run_binary = |args: &[&str], url: Option<&str>| {
        let mut command = Command::new(binary);
        command.args(args).env_remove("DATABASE_URL");
        if let Some(url) = url {
            command.env("DATABASE_URL", url);
        }
        let output = command.output().unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap()
        );
        (output.status.code(), text)
    };
    let dump_arg = dump.path().to_str().unwrap();
    let mut outputs = Vec::new();
    for (args, url, code, last_line) in [
        (
            vec![
                "check",
                "--dump",
                dump_arg,
                "--expect-interossea-users",
                "10",
            ],
            Some(test.url.as_str()),
            0,
            "LOGIN EMAILS CHECKED (nothing written)",
        ),
        (
            vec![
                "import",
                "--dump",
                dump_arg,
                "--expect-interossea-users",
                "9",
            ],
            Some(test.url.as_str()),
            1,
            "LOGIN EMAILS FAILED",
        ),
        (
            vec![
                "import",
                "--dump",
                dump_arg,
                "--expect-interossea-users",
                "10",
            ],
            Some(test.url.as_str()),
            0,
            "LOGIN EMAILS VERIFIED written=4",
        ),
        (
            vec![
                "import",
                "--dump",
                dump_arg,
                "--expect-interossea-users",
                "10",
            ],
            Some(test.url.as_str()),
            0,
            "LOGIN EMAILS VERIFIED written=0",
        ),
    ] {
        let (status, text) = run_binary(&args, url);
        assert_eq!(status, Some(code), "{text}");
        assert!(text.lines().any(|line| line == last_line), "{text}");
        outputs.push(text);
    }
    for (args, url) in [
        (vec!["import", "--dump", dump_arg], Some(test.url.as_str())),
        (
            vec![
                "export",
                "--dump",
                dump_arg,
                "--expect-interossea-users",
                "10",
            ],
            Some(test.url.as_str()),
        ),
        (
            vec![
                "check",
                "--dump",
                dump_arg,
                "--expect-interossea-users",
                "zehn",
            ],
            Some(test.url.as_str()),
        ),
        (
            vec![
                "check",
                "--dump",
                dump_arg,
                "--expect-interossea-users",
                "10",
            ],
            None,
        ),
    ] {
        let (status, text) = run_binary(&args, url);
        assert_eq!(status, Some(2), "{args:?}: {text}");
        outputs.push(text);
    }
    let all = outputs.join("\n").to_lowercase();
    assert!(all.contains("rule 4 contact email taken"), "{all}");
    assert!(
        !all.contains(MARKER),
        "an id or address was printed:\n{all}"
    );
    for (user, existing, contact, _, _) in v1_users() {
        for value in [Some(user), existing, contact].into_iter().flatten() {
            assert!(!all.contains(&value.trim().to_lowercase()), "{value}");
        }
    }
    db.pool.close().await;
    test.drop().await;
}
