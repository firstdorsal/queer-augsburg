//! The login emails of the existing users, taken over once from Interossea's dump at the rollout of
//! the own login. Nothing is guessed: a user gets an address only by the rules below, and
//! everything else is counted for the owner, who fixes what matters by hand.
//!
//! Rules per v1 user (first match wins):
//! 1. An Interossea account with the user's id and a usable email: that address, verified.
//! 2. No Interossea account, a member record with a usable email: that address, unverified.
//! 3. Neither: nothing (`no source`).
//! 4. Collisions after folding: rule-1 users sharing an address all get nothing; a rule-2
//!    user whose address is a rule-1 user's, or already another account's, gets nothing;
//!    rule-2 users sharing an address all get nothing. A rule-1 user whose address is already
//!    another account's gets nothing either.
//! 5. An address that is empty or does not parse: nothing, and no fallback to the other source.
//!
//! A user whose login email is already set keeps it. Addresses are checked with
//! `auth::email::parse_login_email` (which brings them to NFC) and folded by Postgres
//! (`fold_login_email`), so the server finds the accounts by the same spelling.
//!
//! Prints names and counts only, never an id or an address (`Report::render`).

use super::reader::{self, SourceError};
use super::{describe_anyhow, describe_sqlx, DATABASE_WAIT};
use crate::auth::email::parse_login_email;
use crate::auth::store::fold_login_emails;
use sqlx::postgres::{PgConnection, PgPool, PgPoolOptions};
use sqlx::Connection;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::path::PathBuf;

pub const INTEROSSEA_DATABASE: &str = "interossea";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Reads and reports what an import would write; writes nothing. Works on a database
    /// without migration 2 (no `users.email` yet: every user counts as without one).
    Check,
    /// Applies the schema, writes in one transaction, reads back and compares.
    Import,
}

#[derive(Debug, Clone)]
pub struct Options {
    pub mode: Mode,
    /// The mongodump directory; `<dump>/interossea/users.bson` must exist.
    pub dump_dir: PathBuf,
    /// The number of documents in Interossea's `users`, counted by the owner on the live
    /// database, never taken from the dump: a wrong or empty dump cannot pass.
    pub expected_interossea_users: u64,
}

/// Why a run could not get to its report. Prints without any data.
#[derive(Debug)]
pub enum Failure {
    Source(SourceError),
    /// The dump has another number of Interossea users than the owner counted.
    CountMismatch {
        read: u64,
        expected: u64,
    },
    /// Interossea users without a string `_id` or `email`.
    Unreadable {
        count: u64,
    },
    Database {
        step: &'static str,
        detail: String,
    },
    /// What was read back after writing is not what was meant to be written. Every count as
    /// it is: rows meant to change, rows the write changed, rows read back, and of those the
    /// ones whose address or verification differs from what was meant.
    VerificationFailed {
        intended: u64,
        written: u64,
        read_back: u64,
        mismatches: u64,
    },
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Failure::Source(e) => write!(f, "{e}"),
            Failure::CountMismatch { read, expected } => write!(
                f,
                "interossea users read {read}, expected {expected}: wrong dump or wrong count"
            ),
            Failure::Unreadable { count } => write!(
                f,
                "interossea_unreadable: {count} users without a string _id or email"
            ),
            Failure::Database { step, detail } => write!(f, "database: {step}: {detail}"),
            Failure::VerificationFailed {
                intended,
                written,
                read_back,
                mismatches,
            } => write!(
                f,
                "verification: {intended} users to write, {written} written, {read_back} read \
                 back, {mismatches} of them differ from what was meant"
            ),
        }
    }
}

impl std::error::Error for Failure {}

impl From<SourceError> for Failure {
    fn from(e: SourceError) -> Self {
        Failure::Source(e)
    }
}

/// Counts of a run. Every user of the database is in exactly one of the rule counts or in
/// `kept existing`/`without source`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub mode: Mode,
    pub interossea_read: u64,
    pub interossea_expected: u64,
    pub interossea_without_user: u64,
    pub users: u64,
    pub rule1: u64,
    pub rule1_written: u64,
    pub rule1_unchanged: u64,
    pub login_differs_from_contact: u64,
    pub rule2: u64,
    pub rule2_written: u64,
    pub rule2_unchanged: u64,
    pub no_source: u64,
    pub duplicate_login_email: u64,
    pub login_email_taken: u64,
    pub contact_email_taken: u64,
    pub duplicate_contact_email: u64,
    pub unusable_email: u64,
    pub kept_existing_differs: u64,
    pub without_login_email: u64,
    pub without_login_email_with_capabilities: u64,
    pub without_login_email_approved: u64,
}

impl Report {
    /// All counts zero.
    pub fn new(mode: Mode) -> Self {
        Self {
            mode,
            interossea_read: 0,
            interossea_expected: 0,
            interossea_without_user: 0,
            users: 0,
            rule1: 0,
            rule1_written: 0,
            rule1_unchanged: 0,
            login_differs_from_contact: 0,
            rule2: 0,
            rule2_written: 0,
            rule2_unchanged: 0,
            no_source: 0,
            duplicate_login_email: 0,
            login_email_taken: 0,
            contact_email_taken: 0,
            duplicate_contact_email: 0,
            unusable_email: 0,
            kept_existing_differs: 0,
            without_login_email: 0,
            without_login_email_with_capabilities: 0,
            without_login_email_approved: 0,
        }
    }

    pub fn written(&self) -> u64 {
        self.rule1_written + self.rule2_written
    }

    pub fn render(&self) -> String {
        use std::fmt::Write;
        let write_word = match self.mode {
            Mode::Check => "to write",
            Mode::Import => "written",
        };
        let mut out = String::new();
        let mut line = |name: &str, value: u64, rest: String| {
            let _ = writeln!(out, "{name:<38}{value:>5}{rest}");
        };
        line(
            "interossea users read",
            self.interossea_read,
            format!("  (expected {})", self.interossea_expected),
        );
        line(
            "interossea accounts without v1 user",
            self.interossea_without_user,
            String::new(),
        );
        line("v1 users", self.users, String::new());
        line(
            "rule 1 interossea id",
            self.rule1,
            format!(
                "  {write_word} {}  unchanged {}",
                self.rule1_written, self.rule1_unchanged
            ),
        );
        line(
            "  login differs from contact email",
            self.login_differs_from_contact,
            String::new(),
        );
        line(
            "rule 2 contact email",
            self.rule2,
            format!(
                "  {write_word} {}  unchanged {}",
                self.rule2_written, self.rule2_unchanged
            ),
        );
        line("rule 3 no source", self.no_source, String::new());
        line(
            "rule 4 duplicate login email",
            self.duplicate_login_email,
            String::new(),
        );
        line(
            "rule 4 login email taken",
            self.login_email_taken,
            String::new(),
        );
        line(
            "rule 4 contact email taken",
            self.contact_email_taken,
            String::new(),
        );
        line(
            "rule 4 duplicate contact email",
            self.duplicate_contact_email,
            String::new(),
        );
        line("rule 5 unusable email", self.unusable_email, String::new());
        line(
            "kept existing (differs)",
            self.kept_existing_differs,
            String::new(),
        );
        line(
            "users without login email",
            self.without_login_email,
            format!(
                "  (with capabilities {}, approved members {})",
                self.without_login_email_with_capabilities, self.without_login_email_approved
            ),
        );
        match self.mode {
            Mode::Check => {
                let _ = writeln!(out, "LOGIN EMAILS CHECKED (nothing written)");
            }
            Mode::Import => {
                let _ = writeln!(out, "LOGIN EMAILS VERIFIED written={}", self.written());
            }
        }
        out
    }
}

/// A v1 user as the rules see it.
struct V1User {
    id: String,
    /// `users.email`, already set.
    existing: Option<String>,
    contact: Option<String>,
    has_capabilities: bool,
    approved: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Rule {
    Interossea,
    Contact,
}

/// An address the rules give a user, before collisions.
struct Candidate {
    rule: Rule,
    email: String,
}

/// A login email the import writes.
struct Write {
    user_id: String,
    email: String,
    rule: Rule,
}

pub async fn run(options: &Options, database_url: &str) -> Result<Report, Failure> {
    let (interossea, read) = read_interossea(options)?;
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(DATABASE_WAIT)
        .connect(database_url)
        .await
        .map_err(|e| database("connect", &e))?;
    let result = import(options, &pool, &interossea, read).await;
    pool.close().await;
    result
}

/// Interossea's users from the dump, id to email, and how many documents were read (the
/// owner's count, or it fails).
fn read_interossea(options: &Options) -> Result<(HashMap<String, String>, u64), Failure> {
    let db_dir = reader::database_dir(&options.dump_dir, INTEROSSEA_DATABASE)?;
    let documents = reader::read_collection(&db_dir, "users")?;
    let read = documents.len() as u64;
    if read != options.expected_interossea_users {
        return Err(Failure::CountMismatch {
            read,
            expected: options.expected_interossea_users,
        });
    }
    let mut interossea = HashMap::new();
    let mut unreadable = 0u64;
    for document in &documents {
        match (document.get_str("_id"), document.get_str("email")) {
            (Ok(id), Ok(email)) => {
                interossea.insert(id.to_string(), email.to_string());
            }
            _ => unreadable += 1,
        }
    }
    if unreadable > 0 {
        return Err(Failure::Unreadable { count: unreadable });
    }
    Ok((interossea, read))
}

/// Reads the users, applies the rules and, for an import, writes and verifies, in one
/// transaction (a check rolls it back).
async fn import(
    options: &Options,
    pool: &PgPool,
    interossea: &HashMap<String, String>,
    interossea_read: u64,
) -> Result<Report, Failure> {
    if options.mode == Mode::Import {
        crate::db::DB::new(pool.clone())
            .migrate()
            .await
            .map_err(|e| Failure::Database {
                step: "schema",
                detail: describe_anyhow(&e),
            })?;
    }
    let mut connection = pool.acquire().await.map_err(|e| database("connect", &e))?;
    let mut tx = connection
        .begin()
        .await
        .map_err(|e| database("begin", &e))?;
    if options.mode == Mode::Import {
        // Nobody else writes users while this runs (the server is stopped in the runbook;
        // this makes it certain).
        sqlx::query!("LOCK TABLE users IN EXCLUSIVE MODE")
            .execute(&mut *tx)
            .await
            .map_err(|e| database("lock", &e))?;
    }
    if options.mode == Mode::Check {
        fold_function_for_check(&mut tx).await?;
    }
    let users = read_users(&mut tx).await?;
    // Every address, folded once by Postgres.
    let mut raw: Vec<String> = interossea.values().cloned().collect();
    raw.extend(users.iter().filter_map(|user| user.contact.clone()));
    let folded = fold(&mut tx, &raw).await?;
    let (mut report, writes) = plan(&users, interossea, &folded, options.mode);
    report.interossea_read = interossea_read;
    report.interossea_expected = options.expected_interossea_users;
    if options.mode == Mode::Check {
        tx.rollback().await.map_err(|e| database("rollback", &e))?;
        return Ok(report);
    }
    write_and_verify(&mut tx, &writes, chrono::Utc::now().timestamp_millis()).await?;
    tx.commit().await.map_err(|e| database("commit", &e))?;
    Ok(report)
}

/// The rules: what each user gets, counted. `folded` maps each raw address to its folded form,
/// `None` for an unusable one.
fn plan(
    users: &[V1User],
    interossea: &HashMap<String, String>,
    folded: &HashMap<String, Option<String>>,
    mode: Mode,
) -> (Report, Vec<Write>) {
    let mut report = Report {
        users: users.len() as u64,
        ..Report::new(mode)
    };
    let user_ids: HashSet<&str> = users.iter().map(|user| user.id.as_str()).collect();
    report.interossea_without_user = interossea
        .keys()
        .filter(|id| !user_ids.contains(id.as_str()))
        .count() as u64;

    let mut candidates: BTreeMap<&str, Candidate> = BTreeMap::new();
    let mut contact_of: HashMap<&str, String> = HashMap::new();
    for user in users {
        let contact = user
            .contact
            .as_ref()
            .and_then(|c| folded.get(c).cloned().flatten());
        if let Some(contact) = &contact {
            contact_of.insert(&user.id, contact.clone());
        }
        let (rule, source) = match interossea.get(&user.id) {
            Some(login) => (Rule::Interossea, login),
            None => match &user.contact {
                Some(contact) => (Rule::Contact, contact),
                None => {
                    report.no_source += 1;
                    continue;
                }
            },
        };
        match folded.get(source).cloned().flatten() {
            Some(email) => {
                candidates.insert(&user.id, Candidate { rule, email });
            }
            None => report.unusable_email += 1,
        }
    }

    // Rule 4. Addresses held by accounts already (another user's, a run before, a login).
    let existing: HashMap<&str, &str> = users
        .iter()
        .filter_map(|user| Some((user.existing.as_deref()?, user.id.as_str())))
        .collect();
    let count_of = |rule: Rule| {
        let mut counts: HashMap<&str, u64> = HashMap::new();
        for candidate in candidates.values().filter(|c| c.rule == rule) {
            *counts.entry(candidate.email.as_str()).or_default() += 1;
        }
        counts
    };
    let login_counts = count_of(Rule::Interossea);
    let contact_counts = count_of(Rule::Contact);
    let mut writes: Vec<Write> = Vec::new();
    for user in users {
        let Some(candidate) = candidates.get(user.id.as_str()) else {
            continue;
        };
        match candidate.rule {
            Rule::Interossea => report.rule1 += 1,
            Rule::Contact => report.rule2 += 1,
        }
        if candidate.rule == Rule::Interossea
            && contact_of
                .get(user.id.as_str())
                .is_some_and(|contact| *contact != candidate.email)
        {
            report.login_differs_from_contact += 1;
        }
        if let Some(existing) = &user.existing {
            if *existing == candidate.email {
                match candidate.rule {
                    Rule::Interossea => report.rule1_unchanged += 1,
                    Rule::Contact => report.rule2_unchanged += 1,
                }
            } else {
                report.kept_existing_differs += 1;
            }
            continue;
        }
        let held_by_other = existing
            .get(candidate.email.as_str())
            .is_some_and(|holder| *holder != user.id);
        let write = || Write {
            user_id: user.id.clone(),
            email: candidate.email.clone(),
            rule: candidate.rule,
        };
        match candidate.rule {
            Rule::Interossea if login_counts[candidate.email.as_str()] > 1 => {
                report.duplicate_login_email += 1;
            }
            Rule::Interossea if held_by_other => report.login_email_taken += 1,
            Rule::Interossea => {
                report.rule1_written += 1;
                writes.push(write());
            }
            Rule::Contact
                if held_by_other || login_counts.contains_key(candidate.email.as_str()) =>
            {
                report.contact_email_taken += 1;
            }
            Rule::Contact if contact_counts[candidate.email.as_str()] > 1 => {
                report.duplicate_contact_email += 1;
            }
            Rule::Contact => {
                report.rule2_written += 1;
                writes.push(write());
            }
        }
    }
    let getting: HashSet<&str> = writes.iter().map(|write| write.user_id.as_str()).collect();
    for user in users {
        if user.existing.is_none() && !getting.contains(user.id.as_str()) {
            report.without_login_email += 1;
            report.without_login_email_with_capabilities += u64::from(user.has_capabilities);
            report.without_login_email_approved += u64::from(user.approved);
        }
    }
    (report, writes)
}

/// Writes the planned login emails (rule 1 verified at `now`, rule 2 unverified), reads every
/// row back and compares; a difference fails with every count.
async fn write_and_verify(
    tx: &mut PgConnection,
    writes: &[Write],
    now: i64,
) -> Result<(), Failure> {
    let ids: Vec<String> = writes.iter().map(|write| write.user_id.clone()).collect();
    let emails: Vec<String> = writes.iter().map(|write| write.email.clone()).collect();
    let verified: Vec<Option<i64>> = writes
        .iter()
        .map(|write| (write.rule == Rule::Interossea).then_some(now))
        .collect();
    let written = sqlx::query!(
        r#"
        UPDATE users SET email = given.email, email_verified_at = given.verified_at
        FROM unnest($1::text[], $2::text[], $3::bigint[]) AS given (id, email, verified_at)
        WHERE users._id = given.id AND users.email IS NULL
        "#,
        &ids,
        &emails,
        &verified as &[Option<i64>],
    )
    .execute(&mut *tx)
    .await
    .map_err(|e| database("write", &e))?
    .rows_affected();
    let stored = sqlx::query!(
        r#"
        SELECT given.id AS "id!", users.email, users.email_verified_at
        FROM unnest($1::text[]) AS given (id) LEFT JOIN users ON users._id = given.id
        "#,
        &ids,
    )
    .fetch_all(&mut *tx)
    .await
    .map_err(|e| database("read back", &e))?;
    let intended: HashMap<&str, (&str, Option<i64>)> = writes
        .iter()
        .zip(&verified)
        .map(|(write, verified)| (write.user_id.as_str(), (write.email.as_str(), *verified)))
        .collect();
    let mismatches = stored
        .iter()
        .filter(|row| {
            intended.get(row.id.as_str())
                != Some(&(row.email.as_deref().unwrap_or(""), row.email_verified_at))
        })
        .count() as u64;
    let intended = writes.len() as u64;
    let read_back = stored.len() as u64;
    if written != intended || read_back != intended || mismatches > 0 {
        return Err(Failure::VerificationFailed {
            intended,
            written,
            read_back,
            mismatches,
        });
    }
    Ok(())
}

fn database(step: &'static str, e: &sqlx::Error) -> Failure {
    Failure::Database {
        step,
        detail: describe_sqlx(e),
    }
}

/// The users with their member's contact address. Before migration 2 there is no
/// `users.email`; the row as JSON has no such key then, and every user counts as without one.
async fn read_users(connection: &mut PgConnection) -> Result<Vec<V1User>, Failure> {
    let rows = sqlx::query!(
        r#"
        SELECT u._id AS id, to_jsonb(u) ->> 'email' AS existing, m.email AS "contact?",
            cardinality(u.capabilities) > 0 AS "has_capabilities!",
            coalesce(m.status = 'Approved', false) AS "approved!"
        FROM users u LEFT JOIN members m ON m.user_id = u._id ORDER BY u._id
        "#
    )
    .fetch_all(&mut *connection)
    .await
    .map_err(|e| database("read users", &e))?;
    Ok(rows
        .into_iter()
        .map(|row| V1User {
            id: row.id,
            existing: row.existing,
            contact: row.contact,
            has_capabilities: row.has_capabilities,
            approved: row.approved,
        })
        .collect())
}

/// The statement of migration 2 that makes `fold_login_email`, as the server's migrations
/// embed it.
fn fold_function_definition() -> Option<String> {
    let migration = crate::db::MIGRATOR
        .iter()
        .find(|migration| migration.version == 2)?;
    let sql = migration.sql.as_str();
    let start = sql.find("CREATE FUNCTION fold_login_email(")?;
    let length = sql[start..].find(';')? + 1;
    Some(sql[start..start + length].to_string())
}

/// A check runs before migration 2 too, where `fold_login_email` does not exist yet: then it
/// makes the function from migration 2's own statement in the check's transaction, which is
/// rolled back, so the addresses are folded exactly as the server will fold them and the
/// database is left as it was.
async fn fold_function_for_check(tx: &mut PgConnection) -> Result<(), Failure> {
    let exists = sqlx::query_scalar!(
        r#"SELECT to_regprocedure('fold_login_email(text)') IS NOT NULL AS "exists!""#
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(|e| database("fold function", &e))?;
    if exists {
        return Ok(());
    }
    let statement = fold_function_definition().ok_or_else(|| Failure::Database {
        step: "fold function",
        detail: "migration 2 has no statement CREATE FUNCTION fold_login_email".to_string(),
    })?;
    sqlx::raw_sql(sqlx::AssertSqlSafe(statement))
        .execute(&mut *tx)
        .await
        .map_err(|e| database("fold function", &e))?;
    Ok(())
}

/// Each address as the server will look it up, or `None` if it is unusable (rule 5): it
/// must pass `parse_login_email` before and after Postgres folds it.
async fn fold(
    connection: &mut PgConnection,
    raw: &[String],
) -> Result<HashMap<String, Option<String>>, Failure> {
    let usable: Vec<(String, String)> = raw
        .iter()
        .filter_map(|raw| Some((raw.clone(), parse_login_email(raw)?)))
        .collect();
    let parsed: Vec<String> = usable.iter().map(|(_, parsed)| parsed.clone()).collect();
    let folded = fold_login_emails(connection, &parsed)
        .await
        .map_err(|e| database("fold", &e))?;
    let mut result: HashMap<String, Option<String>> =
        raw.iter().map(|raw| (raw.clone(), None)).collect();
    for ((raw, _), folded) in usable.into_iter().zip(folded) {
        let still_usable = parse_login_email(&folded).is_some_and(|again| again == folded);
        result.insert(raw, still_usable.then_some(folded));
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_check_takes_the_fold_function_from_migration_2() {
        let statement = fold_function_definition().unwrap();
        assert!(statement.starts_with("CREATE FUNCTION fold_login_email(email text)"));
        assert!(
            statement.ends_with("RETURN normalize(lower(btrim(email) COLLATE pg_c_utf8), NFC);")
        );
    }

    #[test]
    fn the_report_is_names_and_numbers() {
        let report = Report {
            interossea_read: 3,
            interossea_expected: 3,
            rule1: 2,
            rule1_written: 2,
            rule2: 1,
            rule2_written: 1,
            ..Report::new(Mode::Import)
        };
        let text = report.render();
        assert!(
            text.contains("interossea users read                     3  (expected 3)\n"),
            "{text}"
        );
        assert!(
            text.ends_with("LOGIN EMAILS VERIFIED written=3\n"),
            "{text}"
        );
        let check = Report {
            mode: Mode::Check,
            ..report
        };
        let text = check.render();
        assert!(text.contains("to write 2  unchanged 0"), "{text}");
        assert!(text.ends_with("LOGIN EMAILS CHECKED (nothing written)\n"));
        assert!(text.is_ascii(), "{text}");
    }

    #[test]
    fn failures_print_without_data() {
        assert_eq!(
            Failure::CountMismatch {
                read: 2,
                expected: 3
            }
            .to_string(),
            "interossea users read 2, expected 3: wrong dump or wrong count"
        );
        assert_eq!(
            Failure::Unreadable { count: 1 }.to_string(),
            "interossea_unreadable: 1 users without a string _id or email"
        );
        // Every count as it is: no mismatch is made up where the counts differ.
        assert_eq!(
            Failure::VerificationFailed {
                intended: 4,
                written: 3,
                read_back: 4,
                mismatches: 0
            }
            .to_string(),
            "verification: 4 users to write, 3 written, 4 read back, 0 of them differ from \
             what was meant"
        );
    }
}
