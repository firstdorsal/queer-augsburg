//! A schema of its own for a unit test that needs the database, in the database
//! `TEST_DATABASE_URL` names: the shape of `tests/db_support`'s `TestSchema`, which only the
//! integration tests reach. For what an integration test cannot call, a private function of the
//! library.

use crate::db::DB;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{AssertSqlSafe, Connection, PgConnection};
use std::future::Future;
use std::time::{Duration, Instant};

/// How long a login may take, and how long the removal waits for the schema's locks, as in
/// `tests/db_support`.
const LOGIN_WAIT: Duration = Duration::from_secs(30);

async fn login(options: &PgConnectOptions) -> PgConnection {
    tokio::time::timeout(LOGIN_WAIT, PgConnection::connect_with(options))
        .await
        .expect("no login within LOGIN_WAIT")
        .unwrap()
}

/// Runs `body` with the connection options of a schema of its own, and removes the schema
/// afterwards, its sessions first, also when `body` panicked: the body runs as a task of its
/// own, and its panic is raised again once the schema is gone. The removal waits at most
/// [`LOGIN_WAIT`] for the schema's locks. Skipped without `TEST_DATABASE_URL`, outside CI.
/// Not covered, as in `tests/db_support`: a process that ends without unwinding.
pub(crate) async fn in_a_schema_of_its_own<F, Fut>(body: F)
where
    F: FnOnce(PgConnectOptions) -> Fut,
    Fut: Future<Output = ()> + Send + 'static,
{
    let Ok(url) = std::env::var("TEST_DATABASE_URL") else {
        assert!(
            std::env::var("CI").is_err(),
            "CI must set TEST_DATABASE_URL"
        );
        eprintln!("skipped: TEST_DATABASE_URL is not set");
        return;
    };
    let server: PgConnectOptions = url.parse().unwrap();
    // Lower-case letters, digits and `_`: a plain identifier, also inside `search_path`.
    let name = format!(
        "qa_test_{}",
        crate::utils::generate_id(12)
            .to_lowercase()
            .replace('-', "_")
    );
    let mut connection = login(&server).await;
    sqlx::query(AssertSqlSafe(format!("CREATE SCHEMA \"{name}\"")))
        .execute(&mut connection)
        .await
        .unwrap();
    let options = server
        .clone()
        .options([("search_path", &name)])
        .application_name(&name);
    let outcome = tokio::spawn(body(options)).await;

    let removal = async {
        sqlx::query(
            "SELECT pg_terminate_backend(pid, $2) FROM pg_stat_activity \
             WHERE application_name = $1 AND pid <> pg_backend_pid()",
        )
        .bind(&name)
        .bind(i64::try_from(LOGIN_WAIT.as_millis()).unwrap())
        .fetch_all(&mut connection)
        .await?;
        sqlx::query(AssertSqlSafe(format!(
            "SET lock_timeout = {}",
            LOGIN_WAIT.as_millis()
        )))
        .execute(&mut connection)
        .await?;
        sqlx::query(AssertSqlSafe(format!(
            "DROP SCHEMA IF EXISTS \"{name}\" CASCADE"
        )))
        .execute(&mut connection)
        .await?;
        Ok::<_, sqlx::Error>(())
    }
    .await;
    if let Err(error) = &removal {
        eprintln!("schema {name} is left behind: {error}");
    }
    if let Err(panicked) = outcome {
        std::panic::resume_unwind(panicked.into_panic());
    }
    removal.unwrap();
    connection.close().await.unwrap();
}

/// A `DB` on a pool of `max_connections` in the schema of `options`, migrated as the server
/// migrates at every start.
pub(crate) async fn migrated(options: PgConnectOptions, max_connections: u32) -> DB {
    let pool = PgPoolOptions::new()
        .max_connections(max_connections)
        .acquire_timeout(LOGIN_WAIT)
        .connect_with(options)
        .await
        .unwrap();
    let db = DB::new(pool);
    db.migrate().await.unwrap();
    db
}

/// How long [`until_lock_waits`] waits for the statements to reach their lock, as the
/// integration tests wait for a condition (`tests/auth_support`'s `DEADLINE`): long enough
/// for a slow runner, the state is polled.
const LOCK_WAIT: Duration = Duration::from_secs(20);

/// Waits until exactly `count` statements of the schema's sessions wait for a lock (a row's,
/// or an advisory one): they have done everything up to it, and nothing after it. `db` is of
/// that schema; `what` names the wait in the failure after [`LOCK_WAIT`].
pub(crate) async fn until_lock_waits(db: &DB, count: i64, what: &str) {
    let started = Instant::now();
    loop {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity \
             WHERE application_name = current_setting('application_name') \
             AND wait_event_type = 'Lock'",
        )
        .fetch_one(&db.pool)
        .await
        .unwrap();
        if waiting == count {
            return;
        }
        assert!(
            started.elapsed() < LOCK_WAIT,
            "{what}: {waiting} of {count} wait for a lock"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}
