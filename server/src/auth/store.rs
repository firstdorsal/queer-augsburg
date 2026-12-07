//! Every query of the login, as methods of `DB` like the rest of the server's queries. "Now"
//! is always a parameter, in milliseconds, so the tests can move time.
//!
//! Login emails are folded by the statements themselves, with the SQL function
//! `fold_login_email` (see `migrations-sql/0002_own_auth.sql`); whether a session is live is
//! the SQL function `session_live`, and a request moves a session on with `slide_session`.

use super::ids::{CeremonyId, PasskeyId};
use super::mail::{AccountChange, AccountNotice, NoticeKind};
use super::tokens::{new_token, Token};
use super::{
    SessionRef, HOUR_MS, MAGIC_LINKS_PER_ADDRESS_HOUR, MAGIC_LINKS_PER_HOUR,
    MAGIC_LINK_COOLDOWN_MS, MAGIC_LINK_LIFETIME_MS, MAX_PASSKEYS, NOTICE_CLAIM_MS,
    NOTICE_GIVE_UP_MS, NOTICE_INTERVAL_MS, NOTICE_RETRY_MAX_MS, NOTICE_RETRY_MIN_MS,
    SESSION_ABSOLUTE_MS, SESSION_IDLE_MS, SESSION_TOUCH_INTERVAL_MS,
};
use crate::db::{store_member_data, DB};
use crate::types::{
    AdminCreateMemberLoginEmail, PasskeyInfo, SecondFactorKind, SessionMethod, SubmittedMember,
};
use crate::utils::generate_id;
use anyhow::Context;
use sqlx::postgres::PgConnection;
use sqlx::types::Json;
use sqlx::{Connection, Postgres, Transaction};
use uuid::Uuid;
use webauthn_rs::prelude::Passkey;

/// Why a link cannot be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkProblem {
    /// No such link (or not a token at all).
    Invalid,
    Expired,
    Used,
    /// No account has the address as login email, but it is the contact address of a member
    /// whose account has none (SQL `login_needs_board`). The board sets the member's login
    /// email instead.
    AccountNeedsBoard,
}

/// A link that can be used: who it is for, and whether that address has an account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkTarget {
    pub email: String,
    pub account_exists: bool,
}

/// A login that made a session.
#[derive(Debug)]
pub struct NewSession {
    pub user_id: String,
    /// The account was created by this login.
    pub created: bool,
    pub session: SessionRef,
    /// The cookie's value; only its hash is stored.
    pub cookie_value: String,
    /// The session of the cookie the request came with, now revoked.
    pub replaced: Option<SessionRef>,
}

/// A login by link: the session, and where the link was for.
#[derive(Debug)]
pub struct LinkLogin {
    pub session: NewSession,
    pub redirect_to: String,
}

/// What an editor socket's periodic check found (`document_sync::may_stay`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditorSession {
    Live,
    /// Expired, revoked, or not this user's.
    Gone,
    /// The session is live, the capability `UpdateDocuments` is gone.
    NoPermission,
}

/// Mirrors the Postgres enum `webauthn_ceremony_kind`: every label a row can carry, also
/// `DiscoverableAuthentication`, which only a release with a login by passkey alone stores.
#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::Type)]
#[sqlx(type_name = "webauthn_ceremony_kind")]
pub enum CeremonyKind {
    Registration,
    Authentication,
    DiscoverableAuthentication,
}

/// A ceremony taken from the database (it is gone there).
#[derive(Debug)]
pub struct Ceremony {
    pub kind: CeremonyKind,
    pub user_id: Option<String>,
    pub state: serde_json::Value,
    pub created_at: i64,
}

/// What a registration needs to know about the user.
#[derive(Debug)]
pub struct RegistrationProfile {
    pub webauthn_user_id: Uuid,
    /// The login email: the passkey's only name for its user (the authenticator, and the
    /// provider that syncs it, keep it). No name of the member goes there.
    pub email: Option<String>,
    pub passkey_count: i64,
    pub credential_ids: Vec<Vec<u8>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegisterProblem {
    TooManyPasskeys,
    /// The user has a passkey with this credential id already. Another user's passkey with the
    /// same id is no problem: ids are unique per user.
    Exists,
}

/// A stored passkey as the login sees it, locked until the login is decided.
#[derive(Debug)]
pub(crate) struct StoredPasskey {
    pub user_id: String,
    /// The owner's WebAuthn user handle.
    pub webauthn_user_id: Option<Uuid>,
    pub passkey: Passkey,
}

/// A passkey whose answer `verify` took ([`check_passkey`]).
#[derive(Debug)]
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "no route asks for a passkey yet; the one that does removes this line"
    )
)]
struct CheckedPasskey {
    /// Its row (`webauthn_credentials._id`), which the session records.
    passkey_id: String,
}

/// What a login proved after the mailbox.
#[derive(Debug, Clone, Copy)]
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "no route proves a second factor yet; the one that does removes this line"
    )
)]
enum SecondFactorProof<'a> {
    /// One of the account's passkeys, by its row (`webauthn_credentials._id`): the session
    /// names it, and ends when it is deleted.
    Passkey { passkey_id: &'a str },
    /// A code of the account's Authenticator-App.
    Totp,
}

/// How a login was proven: one variant per kind of row a login makes in `sessions`
/// ([`start_session`]), so no login records what the table's CHECKs refuse, or a passkey as
/// second factor without the passkey.
#[derive(Debug, Clone, Copy)]
enum Proof<'a> {
    /// The mailed link, and what was proven after it.
    Link {
        second_factor: Option<SecondFactorProof<'a>>,
    },
    /// The dev login.
    Dev,
}

/// A passkey that was deleted, and the sessions its logins had, now revoked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeletedPasskey {
    pub name: String,
    pub revoked_sessions: Vec<i64>,
}

/// Rows removed by [`DB::purge_auth`].
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Purged {
    pub sessions: u64,
    pub magic_links: u64,
    pub notices: u64,
}

/// The account notices of one account and recipient taken for one notice mail
/// ([`DB::take_account_notices`]). They count as mailed only once [`DB::notices_mailed`] says
/// so.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoticeMail {
    pub user_id: String,
    /// The recipient: the address the notices were written for, else the account's login
    /// email; `None` if it has none (then nobody is told).
    pub to: Option<String>,
    /// Oldest first.
    pub notices: Vec<AccountNotice>,
    /// The rows taken, and the time they were claimed at (their claim's identity).
    pub ids: Vec<i64>,
    pub claimed_at: i64,
}

impl NoticeMail {
    /// When the notices are taken again after this mail failed: as long after the claim as the
    /// oldest of them had waited by then, at least [`NOTICE_RETRY_MIN_MS`], at most
    /// [`NOTICE_RETRY_MAX_MS`]. So the tries thin out (1, 1, 2, 4, 8 minutes, then every
    /// 10), about 150 in the day before they are given up.
    pub fn retry_at(&self) -> i64 {
        let oldest = self
            .notices
            .first()
            .map_or(self.claimed_at, |notice| notice.at_ms);
        self.claimed_at + (self.claimed_at - oldest).clamp(NOTICE_RETRY_MIN_MS, NOTICE_RETRY_MAX_MS)
    }
}

/// What becomes of claimed notices whose mail did not go out ([`DB::notices_failed`]).
/// Whatever is asked, a change older than [`NOTICE_GIVE_UP_MS`] at the claim is given up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeRetry {
    /// The send failed: the claim is given back, and the notices wait until
    /// [`NoticeMail::retry_at`].
    Later,
    /// The mail can never go out (an address the mailer cannot parse): given up now.
    Never,
}

/// What [`DB::notices_failed`] did with the claimed rows.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct FailedNotices {
    /// Deleted, never to be told.
    pub given_up: u64,
    /// Waiting for another try.
    pub waiting: u64,
}

/// What else a change of the login email does ([`DB::change_login_email`]).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct LoginEmailChange {
    /// Ends every session of the account.
    pub revoke_sessions: bool,
    /// Removes every passkey of the account (and so the sessions their logins made).
    pub remove_passkeys: bool,
}

/// What [`DB::change_login_email`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoginEmailChanged {
    Changed {
        /// The address before, which is told about the change; `None` if there was none.
        old_email: Option<String>,
        /// The address now, folded.
        new_email: String,
        sessions_revoked: u64,
        passkeys_removed: u64,
    },
    /// No user with this id; nothing changed.
    NoSuchUser,
    /// The user has this login email already; nothing changed.
    Unchanged,
    /// Another account has this login email; nothing changed.
    Taken,
}

impl DB {
    // sessions ---------------------------------------------------------------------------

    /// The live session of a cookie and its user, in one round trip; moves the idle expiry on
    /// if the session was last seen more than a minute ago (never past the absolute expiry).
    pub async fn session_by_token_hash(
        &self,
        token_hash: &[u8; 32],
        now: i64,
    ) -> anyhow::Result<Option<(SessionRef, String)>> {
        let row = sqlx::query!(
            r#"
            SELECT s.id, s.user_id, s.created_at, s.method AS "method: SessionMethod",
                slide_session(s.id, $2, $3, $4) AS "expires_at?"
            FROM sessions s
            WHERE s.token_hash = $1 AND session_live(s, $2)
            "#,
            &token_hash[..],
            now,
            SESSION_IDLE_MS,
            now - SESSION_TOUCH_INTERVAL_MS,
        )
        .fetch_optional(&self.pool)
        .await?;
        // A session revoked between the row and its slide is not live either.
        Ok(row.and_then(|row| {
            row.expires_at.map(|expires_at| {
                let session = SessionRef {
                    id: row.id,
                    created_at: row.created_at,
                    method: row.method,
                    expires_at,
                };
                (session, row.user_id)
            })
        }))
    }

    /// The login email of a user; `None` if the user is gone, `Some(None)` if it has none.
    pub async fn login_email_of(&self, user_id: &str) -> anyhow::Result<Option<Option<String>>> {
        let email = sqlx::query_scalar!("SELECT email FROM users WHERE _id = $1", user_id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(email)
    }

    /// Ends one session; `false` if it had already ended.
    pub async fn revoke_session(&self, session: SessionRef, now: i64) -> anyhow::Result<bool> {
        let revoked = sqlx::query!(
            "UPDATE sessions SET revoked_at = $2 WHERE id = $1 AND revoked_at IS NULL",
            session.id,
            now
        )
        .execute(&self.pool)
        .await?
        .rows_affected();
        Ok(revoked == 1)
    }

    /// Ends every session of the user ("überall abmelden"); returns how many were open.
    pub async fn revoke_user_sessions(&self, user_id: &str, now: i64) -> anyhow::Result<u64> {
        let revoked = sqlx::query!(
            "UPDATE sessions SET revoked_at = $2 WHERE user_id = $1 AND revoked_at IS NULL",
            user_id,
            now
        )
        .execute(&self.pool)
        .await?
        .rows_affected();
        Ok(revoked)
    }

    /// The periodic check of an open editor: the session is still live and the user's, and
    /// the user may still edit. Slides the session like a request does, so an open editor
    /// keeps it alive.
    pub async fn editor_session(
        &self,
        session: SessionRef,
        user_id: &str,
        now: i64,
    ) -> anyhow::Result<EditorSession> {
        let row = sqlx::query!(
            r#"
            SELECT EXISTS (
                    SELECT FROM sessions
                    WHERE id = $1 AND user_id = $2 AND slide_session(id, $3, $4, $5) IS NOT NULL
                ) AS "live!",
                EXISTS (
                    SELECT FROM users
                    WHERE _id = $2 AND 'UpdateDocuments' = ANY(capabilities)
                ) AS "may_edit!"
            "#,
            session.id,
            user_id,
            now,
            SESSION_IDLE_MS,
            now - SESSION_TOUCH_INTERVAL_MS,
        )
        .fetch_one(&self.pool)
        .await?;
        Ok(match (row.live, row.may_edit) {
            (false, _) => EditorSession::Gone,
            (true, false) => EditorSession::NoPermission,
            (true, true) => EditorSession::Live,
        })
    }

    // magic links ------------------------------------------------------------------------

    /// Stores a link for `email` (already checked by `parse_login_email`), asked for by
    /// `requester` (`ClientKey::requester`), unless the same requester had one for the address
    /// within the cooldown or has reached its hourly cap, or the address reached its cap over
    /// all requesters. Returns the folded address if it was stored, i.e. where to send the
    /// mail (the account it opens is that address's), and whether an account has it as login
    /// address, which decides whether the server's mail budget may hold the mail back
    /// (`rate_limit::MailTo`). Requests for one address wait for each other (an advisory lock
    /// on the folded address), so the limits hold under concurrency.
    pub async fn store_magic_link(
        &self,
        email: &str,
        redirect_to: &str,
        token_hash: &[u8; 32],
        requester: &[u8; 32],
        now: i64,
    ) -> anyhow::Result<Option<LinkTarget>> {
        let mut tx = self.pool.begin().await?;
        let folded = sqlx::query_scalar!(r#"SELECT fold_login_email($1) AS "folded!""#, email)
            .fetch_one(&mut *tx)
            .await?;
        sqlx::query!(
            "SELECT pg_advisory_xact_lock(hashtextextended('magic_link:' || $1, 0))",
            folded
        )
        .execute(&mut *tx)
        .await?;
        let counts = sqlx::query!(
            r#"
            SELECT count(*) FILTER (WHERE requester = $2 AND created_at > $3) AS "recent!",
                count(*) FILTER (WHERE requester = $2 AND created_at > $4) AS "requester_hour!",
                count(*) FILTER (WHERE created_at > $4) AS "address_hour!",
                EXISTS (SELECT FROM users u WHERE u.email = $1) AS "account_exists!"
            FROM magic_link_tokens WHERE email = $1
            "#,
            folded,
            &requester[..],
            now - MAGIC_LINK_COOLDOWN_MS,
            now - HOUR_MS,
        )
        .fetch_one(&mut *tx)
        .await?;
        if counts.recent > 0
            || counts.requester_hour >= MAGIC_LINKS_PER_HOUR
            || counts.address_hour >= MAGIC_LINKS_PER_ADDRESS_HOUR
        {
            tx.rollback().await?;
            return Ok(None);
        }
        sqlx::query!(
            r#"
            INSERT INTO magic_link_tokens (token_hash, email, redirect_to, requester, created_at,
                expires_at)
            VALUES ($1, $2, $3, $4, $5, $6)
            "#,
            &token_hash[..],
            folded,
            redirect_to,
            &requester[..],
            now,
            now + MAGIC_LINK_LIFETIME_MS,
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(Some(LinkTarget {
            email: folded,
            account_exists: counts.account_exists,
        }))
    }

    /// Who a link is for, without using it up.
    pub async fn inspect_magic_link(
        &self,
        token_hash: &[u8; 32],
        now: i64,
    ) -> anyhow::Result<Result<LinkTarget, LinkProblem>> {
        let row = sqlx::query!(
            r#"
            SELECT t.email, t.consumed_at, t.expires_at,
                EXISTS (SELECT FROM users u WHERE u.email = t.email) AS "account_exists!",
                login_needs_board(t.email) AS "needs_board!"
            FROM magic_link_tokens t WHERE t.token_hash = $1
            "#,
            &token_hash[..]
        )
        .fetch_optional(&self.pool)
        .await?;
        Ok(match row {
            None => Err(LinkProblem::Invalid),
            Some(row) if row.consumed_at.is_some() => Err(LinkProblem::Used),
            Some(row) if row.expires_at <= now => Err(LinkProblem::Expired),
            Some(row) if row.needs_board => Err(LinkProblem::AccountNeedsBoard),
            Some(row) => Ok(LinkTarget {
                email: row.email,
                account_exists: row.account_exists,
            }),
        })
    }

    /// Uses a link up and logs its address in, in one transaction: exactly one of concurrent
    /// uses wins. The account is found by the address or created; `replaced` (the session of
    /// the cookie the request came with) is revoked.
    pub async fn login_with_magic_link(
        &self,
        token_hash: &[u8; 32],
        replaced: Option<SessionRef>,
        now: i64,
    ) -> anyhow::Result<Result<LinkLogin, LinkProblem>> {
        let mut tx = self.pool.begin().await?;
        let consumed = sqlx::query!(
            r#"
            UPDATE magic_link_tokens SET consumed_at = $2
            WHERE token_hash = $1 AND consumed_at IS NULL AND expires_at > $2
            RETURNING email, redirect_to
            "#,
            &token_hash[..],
            now
        )
        .fetch_optional(&mut *tx)
        .await?;
        let Some(link) = consumed else {
            let problem = sqlx::query!(
                "SELECT consumed_at, expires_at FROM magic_link_tokens WHERE token_hash = $1",
                &token_hash[..]
            )
            .fetch_optional(&mut *tx)
            .await?
            .map_or(LinkProblem::Invalid, |row| {
                if row.consumed_at.is_some() {
                    LinkProblem::Used
                } else {
                    LinkProblem::Expired
                }
            });
            tx.rollback().await?;
            return Ok(Err(problem));
        };
        let proof = Proof::Link {
            second_factor: None,
        };
        let Some(session) = login(&mut tx, &link.email, proof, replaced, now).await? else {
            // The link stays unused: once the board has set the address, it works.
            tx.rollback().await?;
            return Ok(Err(LinkProblem::AccountNeedsBoard));
        };
        tx.commit().await?;
        Ok(Ok(LinkLogin {
            session,
            redirect_to: link.redirect_to,
        }))
    }

    /// `POST /api/auth/dev_login/`: what a used link does, for any address, without a link.
    /// `None` where a link would be refused with [`LinkProblem::AccountNeedsBoard`].
    pub async fn dev_login(
        &self,
        email: &str,
        replaced: Option<SessionRef>,
        now: i64,
    ) -> anyhow::Result<Option<NewSession>> {
        let mut tx = self.pool.begin().await?;
        let session = login(&mut tx, email, Proof::Dev, replaced, now).await?;
        tx.commit().await?;
        Ok(session)
    }

    // passkeys ---------------------------------------------------------------------------

    /// The user's passkeys for `GET /api/auth/passkeys/`, newest first.
    pub async fn passkey_list(&self, user_id: &str) -> anyhow::Result<Vec<PasskeyInfo>> {
        let rows = sqlx::query_as!(
            PasskeyInfo,
            r#"
            SELECT _id AS id, name, created_at, last_used_at FROM webauthn_credentials
            WHERE user_id = $1 ORDER BY created_at DESC, _id
            "#,
            user_id
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    /// Gives the user a WebAuthn user handle if it has none (`new_handle`), and returns what
    /// a registration needs. A user that has one keeps it and is not written.
    pub async fn registration_profile(
        &self,
        user_id: &str,
        new_handle: Uuid,
    ) -> anyhow::Result<Option<RegistrationProfile>> {
        // Two registrations at once: the second waits for the first's row lock, then finds a
        // handle and writes nothing.
        sqlx::query!(
            "UPDATE users SET webauthn_user_id = $2 WHERE _id = $1 AND webauthn_user_id IS NULL",
            user_id,
            new_handle
        )
        .execute(&self.pool)
        .await?;
        let row = sqlx::query!(
            r#"
            SELECT u.webauthn_user_id AS "webauthn_user_id!", u.email,
                (SELECT count(*) FROM webauthn_credentials c WHERE c.user_id = u._id)
                    AS "passkey_count!",
                ARRAY(SELECT c.credential_id FROM webauthn_credentials c
                      WHERE c.user_id = u._id ORDER BY c.created_at, c._id)
                    AS "credential_ids!"
            FROM users u WHERE u._id = $1 AND u.webauthn_user_id IS NOT NULL
            "#,
            user_id
        )
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|row| RegistrationProfile {
            webauthn_user_id: row.webauthn_user_id,
            email: row.email,
            passkey_count: row.passkey_count,
            credential_ids: row.credential_ids,
        }))
    }

    /// Keeps the server half of a passkey registration that `user_id` started in `session`
    /// (`store_ceremony` on a connection of the pool, bound to no link).
    pub async fn store_registration_ceremony(
        &self,
        user_id: &str,
        session: SessionRef,
        state: &serde_json::Value,
        now: i64,
    ) -> anyhow::Result<CeremonyId> {
        let mut connection = self.pool.acquire().await?;
        let kind = CeremonyKind::Registration;
        let (user_id, session) = (Some(user_id), Some(session));
        store_ceremony(&mut connection, kind, user_id, session, None, state, now).await
    }

    /// Takes the ceremony of a passkey registration that `user_id` started in `session`
    /// (`take_ceremony` on a connection of the pool, bound to no link). `None` also for a
    /// ceremony of that session that is no registration of this account: it is gone all the
    /// same.
    pub async fn take_registration_ceremony(
        &self,
        id: &CeremonyId,
        user_id: &str,
        session: SessionRef,
        now: i64,
    ) -> anyhow::Result<Option<Ceremony>> {
        let mut connection = self.pool.acquire().await?;
        let taken = take_ceremony(&mut connection, id, Some(session), None, now).await?;
        Ok(taken.filter(|ceremony| {
            ceremony.kind == CeremonyKind::Registration
                && ceremony.user_id.as_deref() == Some(user_id)
        }))
    }

    /// Stores a registered passkey: at most [`MAX_PASSKEYS`] per user (counted under the
    /// user's row lock, so two registrations cannot both take the last place), and a
    /// credential id once per user.
    ///
    /// The lock and the count are two statements on purpose: under READ COMMITTED a statement
    /// reads the snapshot it took when it started, so a count in the statement that waits for
    /// the lock would still see the passkeys from before the wait, and every waiting
    /// registration would take the same last place. The count after the lock takes a snapshot
    /// of its own, which holds every registration that held it before.
    pub async fn register_passkey(
        &self,
        user_id: &str,
        passkey: &Passkey,
        name: &str,
        now: i64,
    ) -> anyhow::Result<Result<PasskeyInfo, RegisterProblem>> {
        let mut tx = self.pool.begin().await?;
        sqlx::query!("SELECT _id FROM users WHERE _id = $1 FOR UPDATE", user_id)
            .fetch_one(&mut *tx)
            .await?;
        let count = sqlx::query_scalar!(
            r#"SELECT count(*) AS "count!" FROM webauthn_credentials WHERE user_id = $1"#,
            user_id
        )
        .fetch_one(&mut *tx)
        .await?;
        if count >= MAX_PASSKEYS {
            tx.rollback().await?;
            return Ok(Err(RegisterProblem::TooManyPasskeys));
        }
        let id = PasskeyId::generate();
        let inserted = sqlx::query_as!(
            PasskeyInfo,
            r#"
            INSERT INTO webauthn_credentials (_id, user_id, credential_id, passkey, name,
                created_at)
            VALUES ($1, $2, $3, $4, $5, $6)
            ON CONFLICT (user_id, credential_id) DO NOTHING
            RETURNING _id AS id, name, created_at, last_used_at
            "#,
            id.as_str(),
            user_id,
            &passkey.cred_id()[..],
            Json(passkey) as _,
            name,
            now,
        )
        .fetch_optional(&mut *tx)
        .await?;
        let Some(info) = inserted else {
            tx.rollback().await?;
            return Ok(Err(RegisterProblem::Exists));
        };
        // With the passkey, so no change goes untold.
        add_notice(
            &mut tx,
            user_id,
            &AccountChange::Passkey {
                change: super::mail::PasskeyChange::Added,
                name: info.name.clone(),
            },
            None,
            now,
        )
        .await?;
        tx.commit().await?;
        Ok(Ok(info))
    }

    pub async fn rename_passkey(
        &self,
        user_id: &str,
        id: &PasskeyId,
        name: &str,
    ) -> anyhow::Result<Option<PasskeyInfo>> {
        let row = sqlx::query_as!(
            PasskeyInfo,
            r#"
            UPDATE webauthn_credentials SET name = $3 WHERE _id = $2 AND user_id = $1
            RETURNING _id AS id, name, created_at, last_used_at
            "#,
            user_id,
            id.as_str(),
            name
        )
        .fetch_optional(&self.pool)
        .await?;
        Ok(row)
    }

    /// Removes one of the user's passkeys and ends the sessions its logins made (a lost
    /// device's session goes with its passkey), and notes the change for the notice mail, in
    /// one transaction. `None` if the user has no such passkey.
    ///
    /// The passkey's row is locked first, as a login with it locks it while it verifies: a
    /// login that holds it commits its session before the delete goes on, and the revoking
    /// statement after the lock takes a snapshot of its own (READ COMMITTED), which holds that
    /// session. Without the lock, the revoke would run before the login's session existed, and
    /// the delete's ON DELETE SET NULL would then leave that session live and without its
    /// passkey.
    pub async fn delete_passkey(
        &self,
        user_id: &str,
        id: &PasskeyId,
        now: i64,
    ) -> anyhow::Result<Option<DeletedPasskey>> {
        let mut tx = self.pool.begin().await?;
        let locked = sqlx::query_scalar!(
            r#"
            SELECT 1 AS "one!" FROM webauthn_credentials WHERE _id = $2 AND user_id = $1
            FOR UPDATE
            "#,
            user_id,
            id.as_str(),
        )
        .fetch_optional(&mut *tx)
        .await?;
        if locked.is_none() {
            tx.rollback().await?;
            return Ok(None);
        }
        // Before the delete, whose ON DELETE SET NULL forgets which sessions were its.
        let revoked_sessions = sqlx::query_scalar!(
            r#"
            UPDATE sessions SET revoked_at = $3
            WHERE credential_id = $2 AND user_id = $1 AND revoked_at IS NULL
            RETURNING id
            "#,
            user_id,
            id.as_str(),
            now
        )
        .fetch_all(&mut *tx)
        .await?;
        let name = sqlx::query_scalar!(
            "DELETE FROM webauthn_credentials WHERE _id = $2 AND user_id = $1 RETURNING name",
            user_id,
            id.as_str(),
        )
        .fetch_one(&mut *tx)
        .await?;
        add_notice(
            &mut tx,
            user_id,
            &AccountChange::Passkey {
                change: super::mail::PasskeyChange::Removed,
                name: name.clone(),
            },
            None,
            now,
        )
        .await?;
        tx.commit().await?;
        Ok(Some(DeletedPasskey {
            name,
            revoked_sessions,
        }))
    }

    // second factors ---------------------------------------------------------------------

    /// The second factors the account has: `Passkey` if it has at least one passkey, `Totp` if
    /// a code confirmed its Authenticator-App (a secret that is set up but not confirmed is
    /// none), in the order the enum declares them, so `Passkey` before `Totp`. These two
    /// conditions must agree with the SQL function `has_second_factor` (the migration of the
    /// second factor), which is true exactly when this list is not empty; for a user that does
    /// not exist the list is empty.
    pub async fn second_factors_of(&self, user_id: &str) -> anyhow::Result<Vec<SecondFactorKind>> {
        let kinds = sqlx::query_scalar!(
            r#"
            SELECT factor.kind AS "kind!: SecondFactorKind"
            FROM (VALUES
                ('Passkey'::session_second_factor,
                    EXISTS (SELECT FROM webauthn_credentials c WHERE c.user_id = $1)),
                ('Totp',
                    EXISTS (SELECT FROM totp_secrets t
                            WHERE t.user_id = $1 AND t.confirmed_at IS NOT NULL))
            ) AS factor (kind, present)
            WHERE factor.present
            ORDER BY factor.kind
            "#,
            user_id
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(kinds)
    }

    // account notices --------------------------------------------------------------------

    /// The notices of `user_id` to one recipient that wait for their mail, claimed at `now`
    /// for one mail, unless a notice mail to that recipient went out less than
    /// [`NOTICE_INTERVAL_MS`] ago or is being sent (a claim younger than
    /// [`NOTICE_CLAIM_MS`]), or its last one failed less than a while ago
    /// ([`NoticeMail::retry_at`]): then they wait for the next one, and
    /// [`Self::users_with_due_notices`] names the account once it is due. Of several
    /// recipients that are due, the one with the oldest waiting notice comes first; a caller
    /// takes again until `None`. Takers for one account wait for each other (an advisory lock),
    /// so at most one mail per recipient goes out per interval however many changes come at
    /// once. The rows count as mailed only once the send succeeded ([`Self::notices_mailed`]);
    /// after a failed one ([`Self::notices_failed`]), or a claim that nobody finished, they are
    /// taken again, until they are given up.
    pub async fn take_account_notices(
        &self,
        user_id: &str,
        now: i64,
    ) -> anyhow::Result<Option<NoticeMail>> {
        let mut tx = self.pool.begin().await?;
        sqlx::query!(
            "SELECT pg_advisory_xact_lock(hashtextextended('account_notice:' || $1, 0))",
            user_id
        )
        .execute(&mut *tx)
        .await?;
        let mut taken = sqlx::query!(
            r#"
            WITH due AS (
                SELECT waiting.to_email FROM account_notices waiting
                WHERE waiting.user_id = $1 AND waiting.mailed_at IS NULL
                    AND NOT EXISTS (
                        SELECT FROM account_notices recent
                        WHERE recent.user_id = $1
                            AND recent.to_email IS NOT DISTINCT FROM waiting.to_email
                            AND (recent.mailed_at > $3
                                OR (recent.mailed_at IS NULL
                                    AND (recent.claimed_at > $4 OR recent.next_try_at > $2)))
                    )
                ORDER BY waiting.changed_at, waiting.id
                LIMIT 1
            )
            UPDATE account_notices n SET claimed_at = $2
            FROM due
            WHERE n.user_id = $1 AND n.mailed_at IS NULL
                AND n.to_email IS NOT DISTINCT FROM due.to_email
            RETURNING n.id, n.kind AS "kind: NoticeKind", n.detail, n.to_email, n.changed_at
            "#,
            user_id,
            now,
            now - NOTICE_INTERVAL_MS,
            now - NOTICE_CLAIM_MS,
        )
        .fetch_all(&mut *tx)
        .await?;
        let Some(first) = taken.first() else {
            tx.rollback().await?;
            return Ok(None);
        };
        let to = match &first.to_email {
            Some(to_email) => Some(to_email.clone()),
            None => {
                sqlx::query_scalar!("SELECT email FROM users WHERE _id = $1", user_id)
                    .fetch_one(&mut *tx)
                    .await?
            }
        };
        tx.commit().await?;
        taken.sort_by_key(|row| (row.changed_at, row.id));
        let ids = taken.iter().map(|row| row.id).collect();
        let notices = taken
            .into_iter()
            .map(|row| {
                let change = AccountChange::from_row(row.kind, row.detail)
                    .with_context(|| format!("account notice {} without its detail", row.id))?;
                Ok(AccountNotice {
                    change,
                    at_ms: row.changed_at,
                })
            })
            .collect::<anyhow::Result<Vec<_>>>()?;
        Ok(Some(NoticeMail {
            user_id: user_id.to_string(),
            to,
            notices,
            ids,
            claimed_at: now,
        }))
    }

    /// The notices of a mail that was sent: mailed at their claim's time, from which the
    /// recipient's next interval counts. Returns the rows marked; none if the claim was taken
    /// over meanwhile (it was older than [`NOTICE_CLAIM_MS`]).
    pub async fn notices_mailed(&self, taken: &NoticeMail) -> anyhow::Result<u64> {
        let marked = sqlx::query!(
            r#"
            UPDATE account_notices SET mailed_at = claimed_at
            WHERE id = ANY($1) AND claimed_at = $2 AND mailed_at IS NULL
            "#,
            &taken.ids,
            taken.claimed_at
        )
        .execute(&self.pool)
        .await?
        .rows_affected();
        Ok(marked)
    }

    /// The notices of a mail that did not go out, as `retry` says (the recipient's interval
    /// counts from its last mail that went out). A change older than [`NOTICE_GIVE_UP_MS`] at
    /// the claim is given up, its row deleted: a mail that can never go out (a removed mailbox
    /// that mailcow refuses) is not tried for good, and the change is not kept for good.
    /// Nothing happens to rows whose claim was taken over meanwhile.
    pub async fn notices_failed(
        &self,
        taken: &NoticeMail,
        retry: NoticeRetry,
    ) -> anyhow::Result<FailedNotices> {
        let mut tx = self.pool.begin().await?;
        let given_up = sqlx::query!(
            r#"
            DELETE FROM account_notices
            WHERE id = ANY($1) AND claimed_at = $2 AND mailed_at IS NULL
                AND ($3 OR changed_at <= $4)
            "#,
            &taken.ids,
            taken.claimed_at,
            retry == NoticeRetry::Never,
            taken.claimed_at - NOTICE_GIVE_UP_MS
        )
        .execute(&mut *tx)
        .await?
        .rows_affected();
        let waiting = sqlx::query!(
            r#"
            UPDATE account_notices SET claimed_at = NULL, next_try_at = $3
            WHERE id = ANY($1) AND claimed_at = $2 AND mailed_at IS NULL
            "#,
            &taken.ids,
            taken.claimed_at,
            (retry == NoticeRetry::Later).then(|| taken.retry_at())
        )
        .execute(&mut *tx)
        .await?
        .rows_affected();
        tx.commit().await?;
        Ok(FailedNotices { given_up, waiting })
    }

    /// The accounts with notices waiting for a recipient whose last notice mail is at least
    /// [`NOTICE_INTERVAL_MS`] old, none of whose notices is being sent, and whose last failed
    /// mail is to be tried again ([`NoticeMail::retry_at`]).
    pub async fn users_with_due_notices(&self, now: i64) -> anyhow::Result<Vec<String>> {
        let users = sqlx::query_scalar!(
            r#"
            SELECT DISTINCT waiting.user_id FROM account_notices waiting
            WHERE waiting.mailed_at IS NULL
                AND NOT EXISTS (
                    SELECT FROM account_notices recent
                    WHERE recent.user_id = waiting.user_id
                        AND recent.to_email IS NOT DISTINCT FROM waiting.to_email
                        AND (recent.mailed_at > $1
                            OR (recent.mailed_at IS NULL
                                AND (recent.claimed_at > $2 OR recent.next_try_at > $3)))
                )
            ORDER BY waiting.user_id
            "#,
            now - NOTICE_INTERVAL_MS,
            now - NOTICE_CLAIM_MS,
            now
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(users)
    }

    // accounts ---------------------------------------------------------------------------

    /// A member created by the board, in one transaction: a new user, created at `now`, the
    /// membership, and the contact address as login email, unverified, when it is usable
    /// (`login_email`, already parsed by `parse_login_email`) and no account has it yet. A
    /// taken or unusable address leaves the member without one; the owner can give one later
    /// (`change-login-email`).
    pub async fn create_member(
        &self,
        member: SubmittedMember,
        login_email: Option<&str>,
        now: i64,
    ) -> anyhow::Result<(String, AdminCreateMemberLoginEmail)> {
        let user_id = generate_id(30);
        let mut tx = self.pool.begin().await?;
        sqlx::query!(
            "INSERT INTO users (_id, created_at) VALUES ($1, $2)",
            user_id,
            now
        )
        .execute(&mut *tx)
        .await?;
        store_member_data(&mut tx, &user_id, member).await?;
        let outcome = match login_email {
            None => AdminCreateMemberLoginEmail::Unusable,
            Some(email) => {
                if set_login_email_if_free(&mut tx, &user_id, email).await? {
                    AdminCreateMemberLoginEmail::Set
                } else {
                    AdminCreateMemberLoginEmail::Taken
                }
            }
        };
        tx.commit().await?;
        Ok((user_id, outcome))
    }

    /// The owner gives an account another login email (`change-login-email`), in one
    /// transaction: the new address (already parsed by `parse_login_email`), unverified until
    /// a link to it is opened; links not yet used to the old address expire, so none of them
    /// makes a new account for it; the old address is told (`account_notices`); and, as
    /// `change` asks, every session ends and every passkey goes. Sessions end in the database
    /// only: this runs outside the server, whose open editors notice within their periodic
    /// check (`EDITOR_CHECK_INTERVAL`).
    ///
    /// The locks are taken in the order the logins take them, each before the account's row:
    /// the passkeys, then the links of the address. In the other order, a login that holds a
    /// passkey or a link while this holds the account would deadlock with it.
    pub async fn change_login_email(
        &self,
        user_id: &str,
        new_email: &str,
        change: LoginEmailChange,
        now: i64,
    ) -> anyhow::Result<LoginEmailChanged> {
        let mut tx = self.pool.begin().await?;
        // The account's passkeys: the order of a login that checks one of them (`check_passkey`,
        // then the account) and of a passkey delete.
        sqlx::query!(
            "SELECT 1 AS one FROM webauthn_credentials WHERE user_id = $1 FOR UPDATE",
            user_id
        )
        .fetch_all(&mut *tx)
        .await?;
        // The links of the address the account has now: the order of a link login (it uses
        // its link up, then takes the account). A login that holds its link finishes first,
        // into this account, and its link, used by then, is skipped here. No further link to
        // the address is stored until the change is decided (the lock `store_magic_link`
        // takes), so none is left to expire once this holds the account. A change that ends
        // without one (the same address, a taken one) rolls the expiry back.
        sqlx::query!(
            r#"
            SELECT pg_advisory_xact_lock(hashtextextended('magic_link:' || email, 0))
            FROM users WHERE _id = $1 AND email IS NOT NULL
            "#,
            user_id
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query!(
            r#"
            UPDATE magic_link_tokens SET expires_at = LEAST(expires_at, $2)
            WHERE email = (SELECT email FROM users WHERE _id = $1) AND consumed_at IS NULL
            "#,
            user_id,
            now
        )
        .execute(&mut *tx)
        .await?;
        let Some(old_email) =
            sqlx::query_scalar!("SELECT email FROM users WHERE _id = $1 FOR UPDATE", user_id)
                .fetch_optional(&mut *tx)
                .await?
        else {
            tx.rollback().await?;
            return Ok(LoginEmailChanged::NoSuchUser);
        };
        let updated = sqlx::query_scalar!(
            r#"
            UPDATE users SET email = fold_login_email($2), email_verified_at = NULL
            WHERE _id = $1 AND email IS DISTINCT FROM fold_login_email($2) COLLATE "C"
            RETURNING email AS "email!"
            "#,
            user_id,
            new_email
        )
        .fetch_optional(&mut *tx)
        .await;
        let new_email = match updated {
            Ok(Some(email)) => email,
            Ok(None) => {
                tx.rollback().await?;
                return Ok(LoginEmailChanged::Unchanged);
            }
            Err(e) if is_unique_violation(&e, "users_email_key") => {
                tx.rollback().await?;
                return Ok(LoginEmailChanged::Taken);
            }
            Err(e) => return Err(e).context("changing the login email"),
        };
        // Again for the address read under the account's lock: it is another one than
        // above if another change of this account ended in between.
        if let Some(old) = &old_email {
            sqlx::query!(
                r#"
                UPDATE magic_link_tokens SET expires_at = LEAST(expires_at, $2)
                WHERE email = $1 AND consumed_at IS NULL
                "#,
                old,
                now
            )
            .execute(&mut *tx)
            .await?;
        }
        let mut sessions_revoked = 0;
        let mut passkeys_removed = 0;
        if change.remove_passkeys {
            sessions_revoked += sqlx::query!(
                r#"
                UPDATE sessions SET revoked_at = $2
                WHERE user_id = $1 AND credential_id IS NOT NULL AND revoked_at IS NULL
                "#,
                user_id,
                now
            )
            .execute(&mut *tx)
            .await?
            .rows_affected();
            let removed = sqlx::query_scalar!(
                "DELETE FROM webauthn_credentials WHERE user_id = $1 RETURNING name",
                user_id
            )
            .fetch_all(&mut *tx)
            .await?;
            for name in &removed {
                let change = AccountChange::Passkey {
                    change: super::mail::PasskeyChange::Removed,
                    name: name.clone(),
                };
                add_notice(&mut tx, user_id, &change, None, now).await?;
            }
            passkeys_removed = removed.len() as u64;
        }
        if change.revoke_sessions {
            sessions_revoked += sqlx::query!(
                "UPDATE sessions SET revoked_at = $2 WHERE user_id = $1 AND revoked_at IS NULL",
                user_id,
                now
            )
            .execute(&mut *tx)
            .await?
            .rows_affected();
        }
        if let Some(old) = &old_email {
            add_notice(
                &mut tx,
                user_id,
                &AccountChange::LoginEmailChanged,
                Some(old),
                now,
            )
            .await?;
        }
        tx.commit().await?;
        Ok(LoginEmailChanged::Changed {
            old_email,
            new_email,
            sessions_revoked,
            passkeys_removed,
        })
    }

    // housekeeping -----------------------------------------------------------------------

    /// Removes sessions ended more than [`ENDED_SESSION_RETENTION_MS`](super::ENDED_SESSION_RETENTION_MS)
    /// ago (revoked or idle; the idle expiry is never after the absolute one), links older
    /// than a day and account notices mailed more than a day ago. Hourly; expired ceremonies
    /// go every minute ([`Self::purge_ceremonies`]).
    pub async fn purge_auth(&self, now: i64) -> anyhow::Result<Purged> {
        let sessions = sqlx::query!(
            "DELETE FROM sessions WHERE LEAST(idle_expires_at, revoked_at) < $1",
            now - super::ENDED_SESSION_RETENTION_MS
        )
        .execute(&self.pool)
        .await?
        .rows_affected();
        let magic_links = sqlx::query!(
            "DELETE FROM magic_link_tokens WHERE created_at < $1",
            now - super::MAGIC_LINK_RETENTION_MS
        )
        .execute(&self.pool)
        .await?
        .rows_affected();
        let notices = sqlx::query!(
            "DELETE FROM account_notices WHERE mailed_at < $1",
            now - super::NOTICE_RETENTION_MS
        )
        .execute(&self.pool)
        .await?
        .rows_affected();
        Ok(Purged {
            sessions,
            magic_links,
            notices,
        })
    }

    /// Removes expired ceremonies. Every minute (`housekeeping`), so the table holds the
    /// ceremonies of their lifetime and one minute more, not of an hour.
    pub async fn purge_ceremonies(&self, now: i64) -> anyhow::Result<u64> {
        let removed = sqlx::query!(
            "DELETE FROM webauthn_ceremonies WHERE expires_at <= $1",
            now
        )
        .execute(&self.pool)
        .await?
        .rows_affected();
        Ok(removed)
    }
}

/// The addresses as `fold_login_email` folds them, in order.
pub async fn fold_login_emails(
    connection: &mut PgConnection,
    emails: &[String],
) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar!(
        r#"
        SELECT fold_login_email(email) AS "folded!"
        FROM unnest($1::text[]) WITH ORDINALITY AS listed (email, position)
        ORDER BY position
        "#,
        emails
    )
    .fetch_all(connection)
    .await
}

/// Keeps the server half of a ceremony for [`CEREMONY_LIFETIME_MS`](super::CEREMONY_LIFETIME_MS),
/// bound to the link `magic_link_token_id` (`magic_link_tokens.id`) if one is given: then
/// only [`take_ceremony`] for that link takes it.
async fn store_ceremony(
    connection: &mut PgConnection,
    kind: CeremonyKind,
    user_id: Option<&str>,
    session: Option<SessionRef>,
    magic_link_token_id: Option<i64>,
    state: &serde_json::Value,
    now: i64,
) -> anyhow::Result<CeremonyId> {
    let id = CeremonyId::generate();
    sqlx::query!(
        r#"
        INSERT INTO webauthn_ceremonies (_id, kind, user_id, session_id, magic_link_token_id,
            state, created_at, expires_at)
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
        "#,
        id.as_str(),
        kind as CeremonyKind,
        user_id,
        session.map(|session| session.id),
        magic_link_token_id,
        state,
        now,
        now + super::CEREMONY_LIFETIME_MS,
    )
    .execute(&mut *connection)
    .await?;
    Ok(id)
}

/// Takes a ceremony exactly once: with `session`, a registration of that session; without,
/// a login ceremony (registrations always have a session). And with `magic_link_token_id`
/// (`magic_link_tokens.id`), a ceremony stored for that link; without, one stored for none.
/// `None` for an unknown, expired or used ceremony and for someone else's, which is left in
/// place for its own: a registration of another session, a ceremony of another link, of a
/// link where none is expected, or of none where one is. The kind and the account of the
/// ceremony taken are the caller's to check.
async fn take_ceremony(
    connection: &mut PgConnection,
    id: &CeremonyId,
    session: Option<SessionRef>,
    magic_link_token_id: Option<i64>,
    now: i64,
) -> anyhow::Result<Option<Ceremony>> {
    let row = sqlx::query!(
        r#"
        DELETE FROM webauthn_ceremonies
        WHERE _id = $1 AND expires_at > $2 AND session_id IS NOT DISTINCT FROM $3
            AND magic_link_token_id IS NOT DISTINCT FROM $4
        RETURNING kind AS "kind: CeremonyKind", user_id, state, created_at
        "#,
        id.as_str(),
        now,
        session.map(|session| session.id),
        magic_link_token_id,
    )
    .fetch_optional(&mut *connection)
    .await?;
    Ok(row.map(|row| Ceremony {
        kind: row.kind,
        user_id: row.user_id,
        state: row.state,
        created_at: row.created_at,
    }))
}

/// Checks a browser's answer against a stored passkey, in the caller's transaction: locks the
/// credential of the account `user_id` with this id until that transaction ends, lets `verify`
/// check the answer against it (and against the ceremony), and if `verify` returns the updated
/// passkey, stores it (counter, backup flags) with the time of its use. `None`: the account
/// has no such credential, and `verify` was not asked, or `verify` refused; nothing was
/// written. A credential id is unique per user only, so a login never looks one up without
/// the user it expects.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "no route asks for a passkey yet; the one that does removes this line"
    )
)]
async fn check_passkey<F>(
    tx: &mut Transaction<'_, Postgres>,
    user_id: &str,
    credential_id: &[u8],
    now: i64,
    verify: F,
) -> anyhow::Result<Option<CheckedPasskey>>
where
    F: FnOnce(StoredPasskey) -> Option<Passkey>,
{
    let row = sqlx::query!(
        r#"
        SELECT c._id, c.user_id, c.passkey AS "passkey: Json<Passkey>", u.webauthn_user_id
        FROM webauthn_credentials c JOIN users u ON u._id = c.user_id
        WHERE c.credential_id = $1 AND c.user_id = $2
        FOR UPDATE OF c
        "#,
        credential_id,
        user_id,
    )
    .fetch_optional(&mut **tx)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let stored = StoredPasskey {
        user_id: row.user_id,
        webauthn_user_id: row.webauthn_user_id,
        passkey: row.passkey.0,
    };
    let Some(updated) = verify(stored) else {
        return Ok(None);
    };
    sqlx::query!(
        "UPDATE webauthn_credentials SET passkey = $2, last_used_at = $3 WHERE _id = $1",
        row._id,
        Json(&updated) as _,
        now
    )
    .execute(&mut **tx)
    .await?;
    Ok(Some(CheckedPasskey {
        passkey_id: row._id,
    }))
}

/// Writes a notice of `change` for the account (to `to_email`, else to its login email when
/// the mail goes out), in the caller's transaction, so the change and its notice are one.
async fn add_notice(
    tx: &mut PgConnection,
    user_id: &str,
    change: &AccountChange,
    to_email: Option<&str>,
    now: i64,
) -> anyhow::Result<()> {
    let (kind, detail) = change.to_row();
    sqlx::query!(
        r#"
        INSERT INTO account_notices (user_id, kind, detail, to_email, changed_at)
        VALUES ($1, $2, $3, $4, $5)
        "#,
        user_id,
        kind as NoticeKind,
        detail,
        to_email,
        now
    )
    .execute(&mut *tx)
    .await?;
    Ok(())
}

/// Gives the user `email` as login email, unverified, if it has none and no other account has
/// it. Behind a savepoint, so the caller's transaction survives a login that took the address
/// between the check and the write. Returns whether it was set.
async fn set_login_email_if_free(
    tx: &mut PgConnection,
    user_id: &str,
    email: &str,
) -> anyhow::Result<bool> {
    let mut savepoint = Connection::begin(&mut *tx).await?;
    let set = sqlx::query!(
        r#"
        UPDATE users SET email = fold_login_email($2)
        WHERE _id = $1 AND email IS NULL
            AND NOT EXISTS (
                SELECT FROM users other WHERE other.email = fold_login_email($2) COLLATE "C"
            )
        "#,
        user_id,
        email
    )
    .execute(&mut *savepoint)
    .await;
    match set {
        Ok(result) => {
            savepoint.commit().await?;
            Ok(result.rows_affected() == 1)
        }
        Err(e) if is_unique_violation(&e, "users_email_key") => {
            savepoint.rollback().await?;
            Ok(false)
        }
        Err(e) => Err(e.into()),
    }
}

/// Finds or creates the account of `email` (verifying the address), then
/// [`start_session`] with `proof`. For a used link and the dev login. Both steps write (the
/// account if the address has none, `email_verified_at`, `last_login_at`, the session), so
/// this runs after the proof is judged: a login that is refused has not come here, or rolls
/// it back. `None`: the address belongs to a member without login email
/// ([`LinkProblem::AccountNeedsBoard`]); nothing was written.
async fn login(
    tx: &mut PgConnection,
    email: &str,
    proof: Proof<'_>,
    replaced: Option<SessionRef>,
    now: i64,
) -> anyhow::Result<Option<NewSession>> {
    let Some((user_id, created)) = account_of_email(tx, email, now).await? else {
        return Ok(None);
    };
    let session = start_session(tx, &user_id, created, proof, replaced, now).await?;
    Ok(Some(session))
}

/// The account whose login email is `email`, or a new one (`generate_id(16)`, as Interossea
/// made them). Marks the address verified and the login time. `None` instead of a new account
/// when the SQL function `login_needs_board` says so. Whatever it finds, it writes (the new
/// account, `email_verified_at`, `last_login_at`): it is part of a login whose proof was
/// accepted, not a way to look an account up before that.
async fn account_of_email(
    tx: &mut PgConnection,
    email: &str,
    now: i64,
) -> anyhow::Result<Option<(String, bool)>> {
    let needs_board = sqlx::query_scalar!(
        r#"SELECT login_needs_board(fold_login_email($1)) AS "needs_board!""#,
        email
    )
    .fetch_one(&mut *tx)
    .await?;
    if needs_board {
        return Ok(None);
    }
    // A new id that some account already has fails on users_pkey, which ON CONFLICT (email)
    // does not cover: tried again once with another id, behind a savepoint so the
    // transaction survives the failed statement.
    let mut savepoint = Connection::begin(&mut *tx).await?;
    match upsert_account(&mut savepoint, email, now).await {
        Ok(account) => {
            savepoint.commit().await?;
            return Ok(Some(account));
        }
        Err(e) if is_unique_violation(&e, "users_pkey") => savepoint.rollback().await?,
        Err(e) => return Err(e).context("finding or creating the account"),
    }
    let account = upsert_account(tx, email, now)
        .await
        .context("finding or creating the account")?;
    Ok(Some(account))
}

/// One try of [`account_of_email`] with a fresh id: the account and whether it is new.
async fn upsert_account(
    tx: &mut PgConnection,
    email: &str,
    now: i64,
) -> sqlx::Result<(String, bool)> {
    let row = sqlx::query!(
        r#"
        INSERT INTO users (_id, email, email_verified_at, created_at, last_login_at)
        VALUES ($1, fold_login_email($2), $3, $3, $3)
        ON CONFLICT (email) DO UPDATE
            SET email_verified_at = COALESCE(users.email_verified_at,
                    EXCLUDED.email_verified_at),
                last_login_at = EXCLUDED.last_login_at
        RETURNING _id, (xmax = 0) AS "created!"
        "#,
        generate_id(16),
        email,
        now
    )
    .fetch_one(&mut *tx)
    .await?;
    Ok((row._id, row.created))
}

/// The session of a login: the old session of the request's cookie revoked, the new session
/// stored with its `proof`: the method, the second factor with `now` as the time it was
/// proven (both columns null without one), and in `credential_id` the passkey that was the
/// second factor. The login time of the account is [`account_of_email`]'s to set.
async fn start_session(
    tx: &mut PgConnection,
    user_id: &str,
    created: bool,
    proof: Proof<'_>,
    replaced: Option<SessionRef>,
    now: i64,
) -> anyhow::Result<NewSession> {
    let (method, second_factor, passkey_id) = match proof {
        Proof::Link {
            second_factor: None,
        } => (SessionMethod::MagicLink, None, None),
        Proof::Link {
            second_factor: Some(SecondFactorProof::Totp),
        } => (SessionMethod::MagicLink, Some(SecondFactorKind::Totp), None),
        Proof::Link {
            second_factor: Some(SecondFactorProof::Passkey { passkey_id }),
        } => (
            SessionMethod::MagicLink,
            Some(SecondFactorKind::Passkey),
            Some(passkey_id),
        ),
        Proof::Dev => (SessionMethod::Dev, None, None),
    };
    let replaced = match replaced {
        Some(session) => sqlx::query!(
            r#"
            UPDATE sessions SET revoked_at = $2 WHERE id = $1 AND revoked_at IS NULL
            RETURNING id, created_at, method AS "method: SessionMethod",
                LEAST(idle_expires_at, $2) AS "expires_at!"
            "#,
            session.id,
            now
        )
        .fetch_optional(&mut *tx)
        .await?
        .map(|row| SessionRef {
            id: row.id,
            created_at: row.created_at,
            method: row.method,
            expires_at: row.expires_at,
        }),
        None => None,
    };
    let Token { value, hash } = new_token();
    let expires_at = now + SESSION_IDLE_MS;
    let id = sqlx::query_scalar!(
        r#"
        INSERT INTO sessions (token_hash, user_id, method, credential_id, second_factor,
            second_factor_at, created_at, last_seen_at, idle_expires_at, absolute_expires_at)
        VALUES ($1, $2, $3, $4, $5, $6, $7, $7, $8, $9)
        RETURNING id
        "#,
        &hash[..],
        user_id,
        method as SessionMethod,
        passkey_id,
        second_factor as Option<SecondFactorKind>,
        second_factor.map(|_| now),
        now,
        expires_at,
        now + SESSION_ABSOLUTE_MS,
    )
    .fetch_one(&mut *tx)
    .await?;
    Ok(NewSession {
        user_id: user_id.to_string(),
        created,
        session: SessionRef {
            id,
            created_at: now,
            method,
            expires_at,
        },
        cookie_value: value,
        replaced,
    })
}

fn is_unique_violation(error: &sqlx::Error, constraint: &str) -> bool {
    matches!(error, sqlx::Error::Database(db)
        if db.is_unique_violation() && db.constraint() == Some(constraint))
}

/// The helpers of this file that no method of `DB` calls yet, or with inputs none passes them
/// yet: a session with a second factor, a ceremony bound to a link, the check of a passkey's
/// answer. The other tests of the store are in `tests/auth_store.rs`.
#[cfg(test)]
mod tests {
    use super::super::webauthn::tests::{counter_of, software_passkey, website, with_counter};
    use super::super::webauthn::{accept_answer, relying_party};
    use super::super::{CEREMONY_LIFETIME_MS, T0};
    use super::*;
    use crate::test_schema::{in_a_schema_of_its_own, migrated, until_lock_waits};
    use sqlx::PgPool;
    use std::sync::Arc;

    const EMAIL: &str = "anna@example.org";
    const PASSKEY_ID: &str = "passkey-of-anna1";

    /// A login of [`EMAIL`] at `at`, in a transaction of its own.
    async fn logged_in(db: &DB, proof: Proof<'_>, at: i64) -> NewSession {
        let mut tx = db.pool.begin().await.unwrap();
        let session = login(&mut tx, EMAIL, proof, None, at)
            .await
            .unwrap()
            .expect("the address needs no board");
        tx.commit().await.unwrap();
        session
    }

    /// What the session's row says of its login: method, second factor, when that was proven,
    /// passkey.
    async fn proof_of(
        pool: &PgPool,
        session: &NewSession,
    ) -> (
        SessionMethod,
        Option<SecondFactorKind>,
        Option<i64>,
        Option<String>,
    ) {
        sqlx::query_as(
            "SELECT method, second_factor, second_factor_at, credential_id FROM sessions \
             WHERE id = $1",
        )
        .bind(session.session.id)
        .fetch_one(pool)
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn a_session_records_the_second_factor_its_login_proved_and_when() {
        in_a_schema_of_its_own(|options| async move {
            let db = migrated(options, 1).await;
            let link = |second_factor| Proof::Link { second_factor };
            // Each login at a time of its own, so the factor's time is that login's.
            for (at, proof, method, second_factor) in [
                (T0 + 1, link(None), SessionMethod::MagicLink, None),
                (
                    T0 + 2,
                    link(Some(SecondFactorProof::Totp)),
                    SessionMethod::MagicLink,
                    Some(SecondFactorKind::Totp),
                ),
                (T0 + 3, Proof::Dev, SessionMethod::Dev, None),
            ] {
                let session = logged_in(&db, proof, at).await;
                assert_eq!(
                    proof_of(&db.pool, &session).await,
                    (method, second_factor, second_factor.map(|_| at), None),
                    "{proof:?}"
                );
                assert_eq!(session.session.method, method);
                assert_eq!(session.session.created_at, at);
            }
        })
        .await;
    }

    /// A passkey as the second factor is in the session's row, so the session ends when the
    /// passkey is deleted.
    #[tokio::test]
    async fn a_session_with_a_passkey_as_second_factor_names_it_and_ends_with_it() {
        in_a_schema_of_its_own(|options| async move {
            let db = migrated(options, 1).await;
            let by_link = logged_in(
                &db,
                Proof::Link {
                    second_factor: None,
                },
                T0,
            )
            .await;
            let user = by_link.user_id.clone();
            // The passkey's row; no login here reads the passkey itself.
            sqlx::query(
                "INSERT INTO webauthn_credentials (_id, user_id, credential_id, passkey, name, \
                 created_at) VALUES ($1, $2, $3, '{}', 'Handy', $4)",
            )
            .bind(PASSKEY_ID)
            .bind(&user)
            .bind(&[7u8; 16][..])
            .bind(T0)
            .execute(&db.pool)
            .await
            .unwrap();
            let second_factor = Some(SecondFactorProof::Passkey {
                passkey_id: PASSKEY_ID,
            });
            let with_passkey = logged_in(&db, Proof::Link { second_factor }, T0 + 1).await;
            assert_eq!(
                proof_of(&db.pool, &with_passkey).await,
                (
                    SessionMethod::MagicLink,
                    Some(SecondFactorKind::Passkey),
                    Some(T0 + 1),
                    Some(PASSKEY_ID.to_string())
                )
            );

            let id = PasskeyId::parse(PASSKEY_ID).unwrap();
            let deleted = db
                .delete_passkey(&user, &id, T0 + 2)
                .await
                .unwrap()
                .expect("the passkey was there");
            assert_eq!(deleted.revoked_sessions, [with_passkey.session.id]);
            let ended: Vec<(i64, Option<i64>)> =
                sqlx::query_as("SELECT id, revoked_at FROM sessions ORDER BY id")
                    .fetch_all(&db.pool)
                    .await
                    .unwrap();
            assert_eq!(
                ended,
                [
                    (by_link.session.id, None),
                    (with_passkey.session.id, Some(T0 + 2))
                ]
            );
        })
        .await;
    }

    #[tokio::test]
    async fn a_ceremony_is_taken_only_for_the_link_it_was_stored_for() {
        in_a_schema_of_its_own(|options| async move {
            let db = migrated(options, 2).await;
            let user = logged_in(
                &db,
                Proof::Link {
                    second_factor: None,
                },
                T0,
            )
            .await
            .user_id;
            let mut links = Vec::new();
            for hash in [[1u8; 32], [2u8; 32]] {
                let link: i64 = sqlx::query_scalar(
                    "INSERT INTO magic_link_tokens (token_hash, email, redirect_to, requester, \
                     created_at, expires_at) VALUES ($1, $2, '/ich', $3, $4, $5) RETURNING id",
                )
                .bind(&hash[..])
                .bind(EMAIL)
                .bind(&[3u8; 32][..])
                .bind(T0)
                .bind(T0 + MAGIC_LINK_LIFETIME_MS)
                .fetch_one(&db.pool)
                .await
                .unwrap();
                links.push(link);
            }
            let (link, other_link) = (links[0], links[1]);
            let state = serde_json::json!({"x": 1});
            let kind = CeremonyKind::Authentication;
            let left = "SELECT count(*) FROM webauthn_ceremonies";

            let mut connection = db.pool.acquire().await.unwrap();
            let bound = store_ceremony(
                &mut connection,
                kind,
                Some(&user),
                None,
                Some(link),
                &state,
                T0,
            )
            .await
            .unwrap();
            let free = store_ceremony(&mut connection, kind, Some(&user), None, None, &state, T0)
                .await
                .unwrap();

            // Left in place: the link's ceremony for no link and for another link, the free
            // one for a link.
            for (id, expected) in [
                (&bound, None),
                (&bound, Some(other_link)),
                (&free, Some(link)),
            ] {
                let taken = take_ceremony(&mut connection, id, None, expected, T0 + 1)
                    .await
                    .unwrap();
                assert!(taken.is_none(), "{expected:?}");
            }
            let count: i64 = sqlx::query_scalar(left)
                .fetch_one(&mut *connection)
                .await
                .unwrap();
            assert_eq!(count, 2);

            // Taken, once: each for what it was stored for.
            let taken = take_ceremony(&mut connection, &bound, None, Some(link), T0 + 1)
                .await
                .unwrap()
                .expect("the link's ceremony");
            assert_eq!(taken.kind, kind);
            assert_eq!(taken.user_id.as_deref(), Some(user.as_str()));
            assert_eq!(taken.state, state);
            assert_eq!(taken.created_at, T0);
            assert!(
                take_ceremony(&mut connection, &bound, None, Some(link), T0 + 1)
                    .await
                    .unwrap()
                    .is_none()
            );
            assert!(take_ceremony(&mut connection, &free, None, None, T0 + 1)
                .await
                .unwrap()
                .is_some());
            let count: i64 = sqlx::query_scalar(left)
                .fetch_one(&mut *connection)
                .await
                .unwrap();
            assert_eq!(count, 0);
        })
        .await;
    }

    /// A login ceremony as a release with a login by passkey alone stored it (no session, no
    /// link; for an account, or discoverable and so for none) is read and taken as any other,
    /// its kind too, which this server stores for nothing. The take of a registration, which
    /// names its session, leaves it in place.
    #[tokio::test]
    async fn a_login_ceremony_of_an_older_release_is_read_and_taken() {
        in_a_schema_of_its_own(|options| async move {
            let db = migrated(options, 2).await;
            let link = Proof::Link {
                second_factor: None,
            };
            let login = logged_in(&db, link, T0).await;
            let user = login.user_id.as_str();
            let mut connection = db.pool.acquire().await.unwrap();
            for (kind, label, account) in [
                (CeremonyKind::Authentication, "Authentication", Some(user)),
                (
                    CeremonyKind::DiscoverableAuthentication,
                    "DiscoverableAuthentication",
                    None,
                ),
            ] {
                let id = CeremonyId::generate();
                sqlx::query(
                    "INSERT INTO webauthn_ceremonies (_id, kind, user_id, state, created_at, \
                     expires_at) VALUES ($1, $2::webauthn_ceremony_kind, $3, '{\"x\": 1}', $4, $5)",
                )
                .bind(id.as_str())
                .bind(label)
                .bind(account)
                .bind(T0)
                .bind(T0 + CEREMONY_LIFETIME_MS)
                .execute(&mut *connection)
                .await
                .unwrap();
                let for_a_registration = Some(login.session);
                let taken = take_ceremony(&mut connection, &id, for_a_registration, None, T0 + 1)
                    .await
                    .unwrap();
                assert!(taken.is_none(), "{label}");
                let taken = take_ceremony(&mut connection, &id, None, None, T0 + 1)
                    .await
                    .unwrap()
                    .unwrap_or_else(|| panic!("the {label} ceremony is taken"));
                assert_eq!(taken.kind, kind);
                assert_eq!(taken.user_id.as_deref(), account);
                assert_eq!(taken.state, serde_json::json!({"x": 1}));
                let again = take_ceremony(&mut connection, &id, None, None, T0 + 1)
                    .await
                    .unwrap();
                assert!(again.is_none(), "{label}");
            }
        })
        .await;
    }

    /// A passkey of a software authenticator, as a registration stores it.
    fn passkey() -> Passkey {
        software_passkey(&relying_party(&website()).unwrap(), &website()).1
    }

    /// The account of [`EMAIL`] with `passkey` registered: the user, and the passkey's row.
    async fn account_with(db: &DB, passkey: &Passkey) -> (String, String) {
        let link = Proof::Link {
            second_factor: None,
        };
        let user = logged_in(db, link, T0).await.user_id;
        let info = db
            .register_passkey(&user, passkey, "Handy", T0)
            .await
            .unwrap()
            .expect("the passkey is stored");
        (user, info.id)
    }

    /// [`check_passkey`] in a transaction of its own, which is committed whatever the answer:
    /// what a refused check leaves behind is what it wrote.
    async fn checked<F>(
        db: &DB,
        user: &str,
        credential_id: &[u8],
        now: i64,
        verify: F,
    ) -> Option<CheckedPasskey>
    where
        F: FnOnce(StoredPasskey) -> Option<Passkey>,
    {
        let mut tx = db.pool.begin().await.unwrap();
        let checked = check_passkey(&mut tx, user, credential_id, now, verify)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        checked
    }

    /// The check reads the stored passkey under a row lock: a check that waits behind another
    /// transaction sees the counter that one wrote, never the one from before.
    #[tokio::test]
    async fn a_passkey_is_checked_as_it_is_under_its_row_lock() {
        in_a_schema_of_its_own(|options| async move {
            let db = Arc::new(migrated(options, 3).await);
            let passkey = passkey();
            let (user, passkey_id) = account_with(&db, &passkey).await;

            let mut holder = db.pool.begin().await.unwrap();
            sqlx::query("SELECT 1 FROM webauthn_credentials FOR UPDATE")
                .execute(&mut *holder)
                .await
                .unwrap();
            let check = {
                let (db, user) = (db.clone(), user.clone());
                let credential_id = passkey.cred_id().to_vec();
                tokio::spawn(async move {
                    let mut seen = None;
                    let verify = |stored: StoredPasskey| {
                        seen = Some(counter_of(&stored.passkey));
                        Some(stored.passkey)
                    };
                    let checked = checked(&db, &user, &credential_id, T0 + 1, verify).await;
                    (seen, checked)
                })
            };
            until_lock_waits(&db, 1, "the check").await;
            sqlx::query(
                "UPDATE webauthn_credentials \
                 SET passkey = jsonb_set(passkey, '{cred,counter}', '41')",
            )
            .execute(&mut *holder)
            .await
            .unwrap();
            holder.commit().await.unwrap();
            let (seen, checked) = check.await.unwrap();
            assert_eq!(seen, Some(41));
            assert_eq!(checked.expect("verify took it").passkey_id, passkey_id);
            let last_used: Option<i64> =
                sqlx::query_scalar("SELECT last_used_at FROM webauthn_credentials")
                    .fetch_one(&db.pool)
                    .await
                    .unwrap();
            assert_eq!(last_used, Some(T0 + 1));
        })
        .await;
    }

    /// The check of a passkey writes only for an answer `verify` took: then the passkey is
    /// stored as `verify` returned it, with the time of its use. A refusal by `verify` and a
    /// credential the owner does not have leave the passkey, the account and the sessions as
    /// they were, also when the caller commits.
    #[tokio::test]
    async fn a_passkey_is_stored_as_verify_returned_it_and_a_refusal_writes_nothing() {
        in_a_schema_of_its_own(|options| async move {
            let db = migrated(options, 1).await;
            let passkey = passkey();
            let (user, passkey_id) = account_with(&db, &passkey).await;
            let written =
                "SELECT (SELECT passkey::text || coalesce(last_used_at::text, ' unused') \
                           FROM webauthn_credentials) || ' ' \
                           || (SELECT last_login_at::text FROM users) || ' ' \
                           || (SELECT count(*)::text FROM sessions)";
            let state = || async {
                sqlx::query_scalar::<_, String>(written)
                    .fetch_one(&db.pool)
                    .await
                    .unwrap()
            };
            let before = state().await;

            let refused = checked(&db, &user, passkey.cred_id(), T0 + 1, |_| None).await;
            assert!(refused.is_none());
            let unknown = checked(&db, &user, &[9; 16], T0 + 1, |_| {
                panic!("verify was asked about a credential the account does not have")
            })
            .await;
            assert!(unknown.is_none());
            assert_eq!(state().await, before);

            assert_eq!(counter_of(&passkey), 0);
            let taken = checked(&db, &user, passkey.cred_id(), T0 + 2, |stored| {
                assert_eq!(stored.user_id, user);
                Some(with_counter(&stored.passkey, 7))
            })
            .await
            .expect("verify took it");
            assert_eq!(taken.passkey_id, passkey_id);
            let (counter, last_used_at): (i64, Option<i64>) = sqlx::query_as(
                "SELECT (passkey #>> '{cred,counter}')::bigint, last_used_at \
                 FROM webauthn_credentials",
            )
            .fetch_one(&db.pool)
            .await
            .unwrap();
            assert_eq!((counter, last_used_at), (7, Some(T0 + 2)));

            // A deleted passkey is a credential the account does not have.
            let id = PasskeyId::parse(&passkey_id).unwrap();
            db.delete_passkey(&user, &id, T0 + 3)
                .await
                .unwrap()
                .expect("the passkey was there");
            let deleted = checked(&db, &user, passkey.cred_id(), T0 + 4, |_| {
                panic!("verify was asked about a deleted passkey")
            })
            .await;
            assert!(deleted.is_none());
        })
        .await;
    }

    /// A credential id is unique per user only (a client that registers with attestation
    /// "none" picks its id, also one another account has): the check finds the passkey of the
    /// owner it is asked for and never another account's with the same id.
    #[tokio::test]
    async fn a_credential_id_finds_only_the_passkey_of_the_owner_asked_for() {
        in_a_schema_of_its_own(|options| async move {
            let db = migrated(options, 1).await;
            let passkey = passkey();
            let (anna, annas_row) = account_with(&db, &passkey).await;
            let mut tx = db.pool.begin().await.unwrap();
            let (mallory, _) = account_of_email(&mut tx, "mallory@example.org", T0)
                .await
                .unwrap()
                .expect("the address needs no board");
            let (nobody, _) = account_of_email(&mut tx, "ohne@example.org", T0)
                .await
                .unwrap()
                .expect("the address needs no board");
            tx.commit().await.unwrap();
            // Mallory's copy of the id; the counter tells the two rows apart.
            let copy = db
                .register_passkey(&mallory, &with_counter(&passkey, 500), "Kopie", T0)
                .await
                .unwrap()
                .expect("another account may have the same credential id");

            for (owner, row, counter) in [(&anna, &annas_row, 0), (&mallory, &copy.id, 500)] {
                let mut seen = None;
                let taken = checked(&db, owner, passkey.cred_id(), T0 + 1, |stored| {
                    seen = Some((stored.user_id.clone(), counter_of(&stored.passkey)));
                    Some(stored.passkey)
                })
                .await
                .expect("verify took it");
                assert_eq!(seen, Some((owner.clone(), counter)));
                assert_eq!(&taken.passkey_id, row);
            }
            let found = checked(&db, &nobody, passkey.cred_id(), T0 + 1, |_| {
                panic!("an account without passkeys found another account's")
            })
            .await;
            assert!(found.is_none());
        })
        .await;
    }

    /// The two halves of a passkey's check together, as a login composes them: the store's
    /// lookup under the row lock with the check of the answer as its `verify`. A signed
    /// answer of the account's passkey is taken, with its counter and the time of its use
    /// stored. An answer whose ceremony started before the stored counter was raised is
    /// refused and writes nothing: the counter is judged against the locked row, not against
    /// the copy the ceremony took at its start.
    #[tokio::test]
    async fn a_signed_answer_is_checked_against_the_locked_row_and_stored() {
        in_a_schema_of_its_own(|options| async move {
            let db = migrated(options, 1).await;
            let webauthn = relying_party(&website()).unwrap();
            let (mut key, passkey) = software_passkey(&webauthn, &website());
            let (user, passkey_id) = account_with(&db, &passkey).await;
            let stored_passkey = || async {
                sqlx::query_as::<_, (Json<Passkey>, Option<i64>)>(
                    "SELECT passkey, last_used_at FROM webauthn_credentials",
                )
                .fetch_one(&db.pool)
                .await
                .unwrap()
            };
            let mut answered = |stored: &Passkey| {
                use webauthn_authenticator_rs::WebauthnAuthenticator;
                let (challenge, ceremony) = webauthn
                    .start_passkey_authentication(std::slice::from_ref(stored))
                    .unwrap();
                let answer = key.do_authentication(website(), challenge).unwrap();
                (answer, ceremony)
            };

            let (answer, ceremony) = answered(&passkey);
            let taken = checked(&db, &user, passkey.cred_id(), T0 + 1, |stored| {
                accept_answer(&webauthn, &answer, &ceremony, &user, stored)
            })
            .await
            .expect("the answer is taken");
            assert_eq!(taken.passkey_id, passkey_id);
            let (Json(moved), last_used_at) = stored_passkey().await;
            assert_eq!((counter_of(&moved), last_used_at), (1, Some(T0 + 1)));

            // The ceremony takes its copy of the passkey with the counter at 1, and its
            // answer counts 2: only the row, raised meanwhile, refuses it.
            let (answer, ceremony) = answered(&moved);
            sqlx::query(
                "UPDATE webauthn_credentials \
                 SET passkey = jsonb_set(passkey, '{cred,counter}', '1000')",
            )
            .execute(&db.pool)
            .await
            .unwrap();
            let (Json(raised), _) = stored_passkey().await;
            let refused = checked(&db, &user, passkey.cred_id(), T0 + 2, |stored| {
                assert_eq!(counter_of(&stored.passkey), 1000);
                accept_answer(&webauthn, &answer, &ceremony, &user, stored)
            })
            .await;
            assert!(refused.is_none());
            let (Json(unchanged), last_used_at) = stored_passkey().await;
            assert_eq!(
                serde_json::to_value(&unchanged).unwrap(),
                serde_json::to_value(&raised).unwrap()
            );
            assert_eq!(last_used_at, Some(T0 + 1));
            // The same answer is taken once the row says what the ceremony's copy says.
            sqlx::query(
                "UPDATE webauthn_credentials \
                 SET passkey = jsonb_set(passkey, '{cred,counter}', '1')",
            )
            .execute(&db.pool)
            .await
            .unwrap();
            let taken = checked(&db, &user, passkey.cred_id(), T0 + 3, |stored| {
                accept_answer(&webauthn, &answer, &ceremony, &user, stored)
            })
            .await;
            assert!(taken.is_some());
        })
        .await;
    }

    /// Stands in for a login that checks a passkey, which no route performs in this commit:
    /// the commit of the verify flow replaces it with the real path. What it does in that
    /// login's place: a login of [`EMAIL`] with the passkey as its second factor that holds
    /// the passkey's row lock inside `verify` until the returned sender sends, once the
    /// returned receiver said it is there; its session.
    fn login_held_in_verify(
        db: &Arc<DB>,
        user: &str,
        credential_id: &[u8],
        now: i64,
    ) -> (
        std::sync::mpsc::Sender<()>,
        tokio::sync::oneshot::Receiver<()>,
        tokio::task::JoinHandle<NewSession>,
    ) {
        let (release, released) = std::sync::mpsc::channel::<()>();
        let (entered, in_verify) = tokio::sync::oneshot::channel();
        let db = db.clone();
        let user = user.to_string();
        let credential_id = credential_id.to_vec();
        let login = tokio::spawn(async move {
            let mut tx = db.pool.begin().await.unwrap();
            let verify = move |stored: StoredPasskey| {
                // Blocks this thread, which hands its other tasks to another worker first:
                // the test's own task, which `entered` wakes, would otherwise wait in this
                // worker's queue behind the block.
                tokio::task::block_in_place(move || {
                    entered.send(()).unwrap();
                    released.recv().unwrap();
                });
                Some(stored.passkey)
            };
            let passkey = check_passkey(&mut tx, &user, &credential_id, now, verify)
                .await
                .unwrap()
                .expect("verify took it");
            let second_factor = Some(SecondFactorProof::Passkey {
                passkey_id: &passkey.passkey_id,
            });
            let session = super::login(&mut tx, EMAIL, Proof::Link { second_factor }, None, now)
                .await
                .unwrap()
                .expect("the address needs no board");
            tx.commit().await.unwrap();
            session
        });
        (release, in_verify, login)
    }

    /// A passkey deleted while a login checks an answer of it: the delete waits for the login,
    /// and the session the login made then ends with the passkey and is named among the
    /// revoked ones (so open editors of it are closed). It never stays live without its
    /// passkey.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_login_racing_a_passkey_delete_loses_its_session_with_the_passkey() {
        in_a_schema_of_its_own(|options| async move {
            let db = Arc::new(migrated(options, 3).await);
            let passkey = passkey();
            let (user, passkey_id) = account_with(&db, &passkey).await;
            let id = PasskeyId::parse(&passkey_id).unwrap();

            let (release, in_verify, login) =
                login_held_in_verify(&db, &user, passkey.cred_id(), T0 + 1);
            in_verify.await.unwrap();
            let delete = {
                let (db, user) = (db.clone(), user.clone());
                tokio::spawn(async move { db.delete_passkey(&user, &id, T0 + 2).await.unwrap() })
            };
            until_lock_waits(&db, 1, "the delete").await;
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
        })
        .await;
    }

    /// The owner removes an account's passkeys (`change-login-email --remove-passkeys`) while
    /// a login checks an answer of one of them: both lock the passkey before the account, so
    /// the change waits for the login instead of deadlocking with it, and the login's session
    /// ends with the passkeys.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn removing_the_passkeys_waits_for_a_login_with_one_of_them() {
        in_a_schema_of_its_own(|options| async move {
            let db = Arc::new(migrated(options, 3).await);
            let passkey = passkey();
            let (user, _) = account_with(&db, &passkey).await;

            let (release, in_verify, login) =
                login_held_in_verify(&db, &user, passkey.cred_id(), T0 + 1);
            in_verify.await.unwrap();
            let change = {
                let (db, user) = (db.clone(), user.clone());
                let change = LoginEmailChange {
                    revoke_sessions: false,
                    remove_passkeys: true,
                };
                tokio::spawn(async move {
                    db.change_login_email(&user, "neu@example.org", change, T0 + 2)
                        .await
                })
            };
            until_lock_waits(&db, 1, "the change").await;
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
        })
        .await;
    }
}
