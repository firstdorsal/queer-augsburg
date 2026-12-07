//! Every query of the login, as methods of `DB` like the rest of the server's queries. "Now"
//! is always a parameter, in milliseconds, so the tests can move time.
//!
//! Login emails are folded by the statements themselves, with the SQL function
//! `fold_login_email` (see `migrations-sql/0002_own_auth.sql`); whether a session is somebody's
//! login is the SQL function `session_is_login` (the migration of the second factor: a live
//! session that proved a second factor if its account has one), and a request moves a session
//! on with `slide_session`.

use super::device::{Browser, Device, Os};
use super::ids::{CeremonyId, PasskeyId};
use super::mail::{AccountChange, AccountNotice, NoticeKind};
use super::tokens::{new_token, Token};
use super::totp;
use super::webauthn::accept_answer;
use super::{
    SessionRef, HOUR_MS, MAGIC_LINKS_PER_ADDRESS_HOUR, MAGIC_LINKS_PER_HOUR,
    MAGIC_LINK_COOLDOWN_MS, MAGIC_LINK_LIFETIME_MS, MAX_PASSKEYS, NOTICE_CLAIM_MS,
    NOTICE_GIVE_UP_MS, NOTICE_INTERVAL_MS, NOTICE_RETRY_MAX_MS, NOTICE_RETRY_MIN_MS,
    SECOND_FACTOR_FAILURES_PER_LINK, SESSIONS_LISTED, SESSION_ABSOLUTE_MS, SESSION_IDLE_MS,
    SESSION_TOUCH_INTERVAL_MS, TOTP_FAILURES_PER_WINDOW, TOTP_FAILURE_WINDOW_MS, TOTP_PENDING_MS,
};
use crate::db::{store_member_data, DB};
use crate::types::{
    AdminCreateMemberLoginEmail, DeviceKind, PasskeyInfo, SecondFactorKind, SessionInfo,
    SessionMethod, SubmittedMember,
};
use crate::utils::generate_id;
use anyhow::Context;
use sqlx::postgres::PgConnection;
use sqlx::types::Json;
use sqlx::{Connection, Postgres, Transaction};
use uuid::Uuid;
use webauthn_rs::prelude::{
    Passkey, PasskeyAuthentication, PublicKeyCredential, RequestChallengeResponse,
};
use webauthn_rs::Webauthn;

/// Why a link cannot be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkProblem {
    /// No such link (or not a token at all).
    Invalid,
    Expired,
    Used,
    /// Wrong second factors were given with it [`SECOND_FACTOR_FAILURES_PER_LINK`] times.
    Void,
    /// No account has the address as login email, but it is the contact address of a member
    /// whose account has none (SQL `login_needs_board`). The board sets the member's login
    /// email instead.
    AccountNeedsBoard,
}

/// What has ended a stored link at `now`, if anything: its use, its voiding or its expiry.
/// Voiding a link also expires it (`expires_at`), so "void" is asked before "expired". The two
/// other problems are the callers' to find: that no link has the token
/// ([`LinkProblem::Invalid`]), and that the link's address asks for the board
/// ([`LinkProblem::AccountNeedsBoard`]).
fn ended_link(
    consumed_at: Option<i64>,
    voided_at: Option<i64>,
    expires_at: i64,
    now: i64,
) -> Option<LinkProblem> {
    if consumed_at.is_some() {
        Some(LinkProblem::Used)
    } else if voided_at.is_some() {
        Some(LinkProblem::Void)
    } else if expires_at <= now {
        Some(LinkProblem::Expired)
    } else {
        None
    }
}

/// A link that was stored: who it is for, and whether that address has an account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkTarget {
    pub email: String,
    pub account_exists: bool,
}

/// A link that can be used ([`DB::inspect_magic_link`]): who it is for, whether that address
/// has an account, and what the account can prove after the link, one of which its login
/// must (none for an account without a second factor, and for an address without an account).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InspectedLink {
    pub email: String,
    pub account_exists: bool,
    pub second_factors: Vec<SecondFactorKind>,
}

/// The second factor a request gave with its link: of the right shape, and not judged yet.
pub enum GivenSecondFactor {
    /// A passkey's answer to the ceremony `ceremony_id`, which
    /// [`DB::start_second_factor_ceremony`] started for the same link.
    Passkey {
        ceremony_id: CeremonyId,
        credential: Box<PublicKeyCredential>,
    },
    /// A code of the Authenticator-App.
    Totp(totp::Code),
}

/// Why a link did not log in ([`DB::login_with_magic_link`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoginRefusal {
    Link(LinkProblem),
    /// The account has a second factor and none was given. The link stays as it was.
    SecondFactorRequired,
    /// A passkey's answer whose ceremony is unknown, expired, or not one started for this
    /// link and account. Nothing is counted: a ceremony lives shorter than a link.
    CeremonyInvalid,
    /// The second factor given was wrong: a passkey's answer that does not verify, or a code
    /// that is wrong, was used before, or of an account without a confirmed
    /// Authenticator-App. It is counted against the link, and a code also against the
    /// account's Authenticator-App.
    SecondFactorRejected {
        /// It was the link's last one ([`SECOND_FACTOR_FAILURES_PER_LINK`]): the link is void.
        link_voided: bool,
        /// It was the wrong code that blocks the account's codes
        /// ([`TOTP_FAILURES_PER_WINDOW`]): that account, whose notice of the block is written.
        blocked_account: Option<String>,
    },
    /// A code, while the account's codes are blocked ([`TOTP_FAILURES_PER_WINDOW`]): not
    /// looked at and not counted.
    TotpBlocked,
}

/// Why the passkey step of a link was not started ([`DB::start_second_factor_ceremony`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecondFactorStartProblem {
    Link(LinkProblem),
    /// The link's address has no account, or its account no passkey.
    NoPasskeys,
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
    /// The session of the cookie the request came with (its id), which this login ended.
    pub replaced: Option<i64>,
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
    /// The session that registers is no login any more: it ended since the request found it,
    /// or the account got its first second factor from another session.
    NoLogin,
}

/// A passkey that was stored, and the account's other sessions it ended: those that proved
/// no second factor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisteredPasskey {
    pub info: PasskeyInfo,
    pub revoked_sessions: Vec<i64>,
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
struct CheckedPasskey {
    /// Its row (`webauthn_credentials._id`), which the session records.
    passkey_id: String,
}

/// What a login proved after the mailbox.
#[derive(Debug, Clone, Copy)]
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

/// A passkey that was deleted, and the sessions that ended with it: those whose login proved
/// it, and those that proved no second factor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeletedPasskey {
    pub name: String,
    pub revoked_sessions: Vec<i64>,
}

/// Why no passkey or Authenticator-App was deleted ([`DB::delete_passkey`],
/// [`DB::delete_totp`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteProblem {
    /// The user has no such passkey, or no Authenticator-App that a code confirmed.
    NotFound,
    /// The session that deletes is no login any more: it ended since the request found it.
    NoLogin,
}

/// Why the setup of an Authenticator-App was not confirmed
/// ([`DB::finish_totp_registration`]). Nothing was written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TotpFinishProblem {
    /// The account has a confirmed Authenticator-App: one per account.
    Exists,
    /// No setup waits for its code: none was started, or it was started
    /// [`TOTP_PENDING_MS`] or longer ago (the hourly purge removes it).
    NotWaiting,
    /// The session's login was no full login of the last 15 minutes at the time the setup
    /// started (`require_fresh_login`).
    LoginTooOld,
    /// The code is not the secret's at this time, or of a step that was used.
    WrongCode,
    /// The session that confirms is no login any more: it ended since the request found it,
    /// or the account got its first second factor from another session.
    NoLogin,
}

/// Rows removed by [`DB::purge_auth`].
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Purged {
    pub sessions: u64,
    pub magic_links: u64,
    pub notices: u64,
    /// Authenticator-Apps whose setup no code confirmed within [`TOTP_PENDING_MS`].
    pub pending_authenticator_apps: u64,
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
    /// Removes every second factor of the account, its passkeys and its Authenticator-App,
    /// and so the sessions that proved one, and those that proved none.
    pub remove_second_factors: bool,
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
        /// A confirmed Authenticator-App was removed (one whose setup waited for its code goes
        /// too, and is not counted: it was no second factor).
        authenticator_app_removed: bool,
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

    /// The session of a cookie that is a login (SQL `session_is_login`) and its user, in one
    /// round trip; moves the idle expiry on if the session was last seen more than a minute
    /// ago (never past the absolute expiry).
    pub async fn session_by_token_hash(
        &self,
        token_hash: &[u8; 32],
        now: i64,
    ) -> anyhow::Result<Option<(SessionRef, String)>> {
        let row = sqlx::query!(
            r#"
            SELECT s.id, s.user_id, s.created_at, s.method AS "method: SessionMethod",
                s.second_factor AS "second_factor: SecondFactorKind", s.second_factor_at,
                slide_session(s.id, $2, $3, $4) AS "expires_at?"
            FROM sessions s
            WHERE s.token_hash = $1 AND session_is_login(s, $2)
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
                    second_factor: row.second_factor.zip(row.second_factor_at),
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

    /// Ends the session of a cookie, whatever it is worth as a login: a session that proved
    /// no second factor is no login while its account has one, and would be one again
    /// without it. Returns the session's id; `None` if no session has the cookie, or it was
    /// ended before.
    pub async fn revoke_session_of_cookie(
        &self,
        token_hash: &[u8; 32],
        now: i64,
    ) -> anyhow::Result<Option<i64>> {
        revoke_session_of_cookie(&mut *self.pool.acquire().await?, token_hash, now).await
    }

    /// Ends every session of the user ("überall abmelden"); returns how many were open.
    ///
    /// Under the account's row, as every statement that writes several session rows of an
    /// account ([`Self::change_login_email`] has the order). A registration and a delete of a
    /// passkey write sessions in two statements under that row: without it, this could hold
    /// a row their second statement waits for and wait for the row their first one wrote.
    pub async fn revoke_user_sessions(&self, user_id: &str, now: i64) -> anyhow::Result<u64> {
        let mut tx = self.pool.begin().await?;
        sqlx::query!("SELECT _id FROM users WHERE _id = $1 FOR UPDATE", user_id)
            .fetch_optional(&mut *tx)
            .await?;
        let revoked = sqlx::query!(
            "UPDATE sessions SET revoked_at = $2 WHERE user_id = $1 AND revoked_at IS NULL",
            user_id,
            now
        )
        .execute(&mut *tx)
        .await?
        .rows_affected();
        tx.commit().await?;
        Ok(revoked)
    }

    /// The user's sessions that are logins (SQL `session_is_login`) for
    /// `GET /api/auth/sessions/`: the one of the request, `current`, and beside it the most
    /// recently active ones, [`SESSIONS_LISTED`] in all; most recent activity first, of
    /// equally recent ones the newest login first. `None` if `current` is not among the
    /// user's logins any more: it ended since the request found it.
    pub async fn sessions_of(
        &self,
        user_id: &str,
        current: SessionRef,
        now: i64,
    ) -> anyhow::Result<Option<Vec<SessionInfo>>> {
        let rows = sqlx::query!(
            r#"
            SELECT listed.id, listed.public_id, listed.created_at, listed.last_seen_at,
                listed.method AS "method: SessionMethod",
                listed.second_factor AS "second_factor: SecondFactorKind",
                listed.device_browser, listed.device_os, listed.device_kind
            FROM (
                SELECT s.id, s.public_id, s.created_at, s.last_seen_at, s.method,
                    s.second_factor, s.device_browser, s.device_os, s.device_kind
                FROM sessions s
                WHERE s.user_id = $1 AND session_is_login(s, $2)
                ORDER BY (s.id = $3) DESC, s.last_seen_at DESC, s.created_at DESC, s.id DESC
                LIMIT $4
            ) listed
            ORDER BY listed.last_seen_at DESC, listed.created_at DESC, listed.id DESC
            "#,
            user_id,
            now,
            current.id,
            SESSIONS_LISTED,
        )
        .fetch_all(&self.pool)
        .await?;
        if !rows.iter().any(|row| row.id == current.id) {
            return Ok(None);
        }
        let sessions = rows
            .into_iter()
            .map(|row| SessionInfo {
                id: row.public_id.to_string(),
                current: row.id == current.id,
                created_at: row.created_at,
                last_seen_at: row.last_seen_at,
                method: row.method,
                second_factor: row.second_factor,
                device: Device::from_stored(
                    row.device_browser.as_deref(),
                    row.device_os.as_deref(),
                    row.device_kind.as_deref(),
                )
                .into(),
            })
            .collect();
        Ok(Some(sessions))
    }

    /// Ends the one of the user's logins (SQL `session_is_login`) that the API names
    /// `public_id` (`POST /api/auth/session_revoke/`). Returns the session's id, for its
    /// open editors to be closed; `None`, with nothing written, if no login of the user has
    /// that id: it is unknown, another account's, or of a session that has ended or is no
    /// login. One statement on one row, so it needs no lock on the account's row
    /// ([`Self::change_login_email`] has the order).
    pub async fn revoke_own_session(
        &self,
        user_id: &str,
        public_id: Uuid,
        now: i64,
    ) -> anyhow::Result<Option<i64>> {
        let revoked = sqlx::query_scalar!(
            r#"
            UPDATE sessions s SET revoked_at = $3
            WHERE s.public_id = $1 AND s.user_id = $2 AND session_is_login(s, $3)
            RETURNING s.id
            "#,
            public_id,
            user_id,
            now
        )
        .fetch_optional(&self.pool)
        .await?;
        Ok(revoked)
    }

    /// The periodic check of an open editor: the session is still a login (SQL
    /// `session_is_login`) and the user's, and the user may still edit. Slides the session
    /// like a request does, so an open editor keeps it alive; a session that is no login is
    /// not moved on (the `CASE` asks first).
    pub async fn editor_session(
        &self,
        session: SessionRef,
        user_id: &str,
        now: i64,
    ) -> anyhow::Result<EditorSession> {
        let row = sqlx::query!(
            r#"
            SELECT EXISTS (
                    SELECT FROM sessions s
                    WHERE s.id = $1 AND s.user_id = $2
                        AND CASE WHEN session_is_login(s, $3)
                            THEN slide_session(s.id, $3, $4, $5) IS NOT NULL
                            ELSE false END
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

    /// Who a link is for and what its account must prove after it, without using it up.
    pub async fn inspect_magic_link(
        &self,
        token_hash: &[u8; 32],
        now: i64,
    ) -> anyhow::Result<Result<InspectedLink, LinkProblem>> {
        let mut connection = self.pool.acquire().await?;
        let row = sqlx::query!(
            r#"
            SELECT t.email, t.consumed_at, t.expires_at, t.voided_at,
                (SELECT u._id FROM users u WHERE u.email = t.email) AS user_id,
                login_needs_board(t.email) AS "needs_board!"
            FROM magic_link_tokens t WHERE t.token_hash = $1
            "#,
            &token_hash[..]
        )
        .fetch_optional(&mut *connection)
        .await?;
        let Some(row) = row else {
            return Ok(Err(LinkProblem::Invalid));
        };
        if let Some(problem) = ended_link(row.consumed_at, row.voided_at, row.expires_at, now) {
            return Ok(Err(problem));
        }
        if row.needs_board {
            return Ok(Err(LinkProblem::AccountNeedsBoard));
        }
        let second_factors = match &row.user_id {
            Some(user_id) => second_factors(&mut connection, user_id).await?,
            None => Vec::new(),
        };
        Ok(Ok(InspectedLink {
            email: row.email,
            account_exists: row.user_id.is_some(),
            second_factors,
        }))
    }

    /// Uses a link up and logs its address in, in one transaction: exactly one of concurrent
    /// uses wins. The account is found by the address or created; its session keeps `device`,
    /// the device of the request; the session of the cookie the request came with
    /// (`replaced`, the cookie's token hash) is ended. An account that
    /// has a second factor is logged in only with `given`, which must prove one of them; for
    /// an account without one, `given` is not looked at.
    ///
    /// A link is used up by a login only. A refusal leaves it as it was, except a wrong
    /// second factor, which is counted on it, and for a code on the account's
    /// Authenticator-App too: those two counts are committed, everything else of a refused
    /// try is rolled back. So the account is looked up without being written, and
    /// `account_of_email` and `start_session`, which write, run after the second factor was
    /// accepted.
    ///
    /// The locks, in the order every transaction of the login takes them (see
    /// [`Self::change_login_email`]): the account's passkeys and the row of its
    /// Authenticator-App; the advisory lock of the address; the link's row; the account's
    /// row. Under the link's row, tries with one link run one after the other, so its count
    /// is exact and no try goes on after the one that voided it. Under the account's row the
    /// account gets no second factor (a registration holds that row), so the factors read
    /// after it are the ones this login must prove, and a session made without one is made
    /// before the account's first factor, which then ends it.
    ///
    /// The first lock statements lock the passkeys and the row of the Authenticator-App the
    /// account has at that moment. A passkey that is registered while this login waits for a
    /// later lock is locked only when an answer names it, after the account's row: out of the
    /// order. That deadlocks with a transaction that holds that passkey and waits for a lock of
    /// this login: another login of the account, a delete of that passkey, the owner's change
    /// of the login email, the deletion of the account. The app's row has the same gap: one
    /// that is set up and confirmed while this login waits is written by the judging of a code,
    /// after the account's row, and deadlocks with its removal ([`Self::delete_totp`]) or the
    /// owner's change of the login email holding it. Postgres ends one of the two with an
    /// error (the request answers 500); nothing is left half done.
    pub async fn login_with_magic_link(
        &self,
        webauthn: &Webauthn,
        token_hash: &[u8; 32],
        given: Option<&GivenSecondFactor>,
        device: Device,
        replaced: Option<&[u8; 32]>,
        now: i64,
    ) -> anyhow::Result<Result<LinkLogin, LoginRefusal>> {
        let mut tx = self.pool.begin().await?;
        // Read without a lock, to find the locks that come before the link's row. A link's
        // address never changes.
        let email = sqlx::query_scalar!(
            "SELECT email FROM magic_link_tokens WHERE token_hash = $1",
            &token_hash[..]
        )
        .fetch_optional(&mut *tx)
        .await?;
        let Some(email) = email else {
            tx.rollback().await?;
            return Ok(Err(LoginRefusal::Link(LinkProblem::Invalid)));
        };
        // In the order of their ids, as every statement that locks all passkeys of an account
        // takes them: two of them never hold one each and wait for the other's.
        sqlx::query!(
            r#"
            SELECT 1 AS one FROM webauthn_credentials
            WHERE user_id = (SELECT _id FROM users WHERE email = $1) ORDER BY _id FOR UPDATE
            "#,
            email
        )
        .fetch_all(&mut *tx)
        .await?;
        sqlx::query!(
            r#"
            SELECT 1 AS one FROM totp_secrets
            WHERE user_id = (SELECT _id FROM users WHERE email = $1) FOR UPDATE
            "#,
            email
        )
        .fetch_optional(&mut *tx)
        .await?;
        sqlx::query!(
            "SELECT pg_advisory_xact_lock(hashtextextended('magic_link:' || $1, 0))",
            email
        )
        .execute(&mut *tx)
        .await?;
        let link = sqlx::query!(
            r#"
            SELECT id, redirect_to, consumed_at, expires_at, voided_at
            FROM magic_link_tokens WHERE token_hash = $1 FOR UPDATE
            "#,
            &token_hash[..]
        )
        .fetch_optional(&mut *tx)
        .await?;
        // Purged since it was read above.
        let Some(link) = link else {
            tx.rollback().await?;
            return Ok(Err(LoginRefusal::Link(LinkProblem::Invalid)));
        };
        if let Some(problem) = ended_link(link.consumed_at, link.voided_at, link.expires_at, now) {
            tx.rollback().await?;
            return Ok(Err(LoginRefusal::Link(problem)));
        }
        let account =
            sqlx::query_scalar!("SELECT _id FROM users WHERE email = $1 FOR UPDATE", email)
                .fetch_optional(&mut *tx)
                .await?;
        let factors = match &account {
            Some(user_id) => second_factors(&mut tx, user_id).await?,
            None => Vec::new(),
        };
        // The passkey a right answer was of, kept for the session's row.
        let checked_passkey;
        let second_factor = match (&account, given) {
            (Some(user_id), given) if !factors.is_empty() => {
                let Some(given) = given else {
                    tx.rollback().await?;
                    return Ok(Err(LoginRefusal::SecondFactorRequired));
                };
                match judge_second_factor(&mut tx, webauthn, user_id, link.id, given, now).await? {
                    Judged::Passkey(checked) => {
                        checked_passkey = checked;
                        Some(SecondFactorProof::Passkey {
                            passkey_id: &checked_passkey.passkey_id,
                        })
                    }
                    Judged::Totp => Some(SecondFactorProof::Totp),
                    Judged::Wrong { codes_blocked } => {
                        let link_voided = count_link_failure(&mut tx, link.id, now).await?;
                        tx.commit().await?;
                        return Ok(Err(LoginRefusal::SecondFactorRejected {
                            link_voided,
                            blocked_account: codes_blocked.then(|| user_id.clone()),
                        }));
                    }
                    Judged::CeremonyInvalid => {
                        tx.rollback().await?;
                        return Ok(Err(LoginRefusal::CeremonyInvalid));
                    }
                    Judged::TotpBlocked => {
                        tx.rollback().await?;
                        return Ok(Err(LoginRefusal::TotpBlocked));
                    }
                }
            }
            _ => None,
        };
        sqlx::query!(
            "UPDATE magic_link_tokens SET consumed_at = $2 WHERE id = $1",
            link.id,
            now
        )
        .execute(&mut *tx)
        .await?;
        let Some((user_id, created)) = account_of_email(&mut tx, &email, now).await? else {
            // The link stays unused: once the board has set the address, it works.
            tx.rollback().await?;
            return Ok(Err(LoginRefusal::Link(LinkProblem::AccountNeedsBoard)));
        };
        match &account {
            // The second factor was judged for the account that was looked up, and the
            // session is for the account found now: its row is held, so they are one.
            Some(judged) => anyhow::ensure!(
                *judged == user_id,
                "the account of a link's address changed under its row lock"
            ),
            // The address had no account when it was looked up, and so no row to lock. If
            // another account was given the address since (the owner's change of a login
            // email), that account is the one found here, with second factors nobody was
            // asked for.
            None => {
                if !second_factors(&mut tx, &user_id).await?.is_empty() {
                    tx.rollback().await?;
                    return Ok(Err(LoginRefusal::SecondFactorRequired));
                }
            }
        }
        let proof = Proof::Link { second_factor };
        let session =
            start_session(&mut tx, &user_id, created, proof, device, replaced, now).await?;
        tx.commit().await?;
        Ok(Ok(LinkLogin {
            session,
            redirect_to: link.redirect_to,
        }))
    }

    /// Starts the passkey step of a link's login: a ceremony for the passkeys of the link's
    /// account, bound to the link, in place of an earlier one of the link. Returns its id and
    /// what the browser gets. The link's row is locked first, as a login locks it before the
    /// account's row, which storing the ceremony touches (its reference to the account): a
    /// start and a login with the same link wait for each other instead of deadlocking.
    pub async fn start_second_factor_ceremony(
        &self,
        webauthn: &Webauthn,
        token_hash: &[u8; 32],
        now: i64,
    ) -> anyhow::Result<Result<(CeremonyId, RequestChallengeResponse), SecondFactorStartProblem>>
    {
        let mut tx = self.pool.begin().await?;
        let link = sqlx::query!(
            r#"
            SELECT id, email, consumed_at, expires_at, voided_at,
                login_needs_board(email) AS "needs_board!"
            FROM magic_link_tokens WHERE token_hash = $1 FOR UPDATE
            "#,
            &token_hash[..]
        )
        .fetch_optional(&mut *tx)
        .await?;
        let Some(link) = link else {
            tx.rollback().await?;
            return Ok(Err(SecondFactorStartProblem::Link(LinkProblem::Invalid)));
        };
        if let Some(problem) = ended_link(link.consumed_at, link.voided_at, link.expires_at, now) {
            tx.rollback().await?;
            return Ok(Err(SecondFactorStartProblem::Link(problem)));
        }
        if link.needs_board {
            tx.rollback().await?;
            return Ok(Err(SecondFactorStartProblem::Link(
                LinkProblem::AccountNeedsBoard,
            )));
        }
        let passkeys = sqlx::query!(
            r#"
            SELECT c.user_id, c.passkey AS "passkey: Json<Passkey>"
            FROM webauthn_credentials c JOIN users u ON u._id = c.user_id
            WHERE u.email = $1 ORDER BY c.created_at, c._id
            "#,
            link.email
        )
        .fetch_all(&mut *tx)
        .await?;
        let Some(user_id) = passkeys.first().map(|row| row.user_id.clone()) else {
            tx.rollback().await?;
            return Ok(Err(SecondFactorStartProblem::NoPasskeys));
        };
        let passkeys: Vec<Passkey> = passkeys.into_iter().map(|row| row.passkey.0).collect();
        let (challenge, state) = webauthn
            .start_passkey_authentication(&passkeys)
            .context("starting the assertion")?;
        sqlx::query!(
            "DELETE FROM webauthn_ceremonies WHERE magic_link_token_id = $1",
            link.id
        )
        .execute(&mut *tx)
        .await?;
        let id = store_ceremony(
            &mut tx,
            CeremonyKind::Authentication,
            Some(&user_id),
            None,
            Some(link.id),
            &serde_json::to_value(&state)?,
            now,
        )
        .await?;
        tx.commit().await?;
        Ok(Ok((id, challenge)))
    }

    /// `POST /api/auth/dev_login/`: what a used link does, for any address, without a link:
    /// the account of `email` found or created (verifying the address), a session of the dev
    /// login that keeps `device`, the device of the request, and the session of the request's
    /// cookie (`replaced`, its token hash) ended.
    /// `None` where a link would be refused with [`LinkProblem::AccountNeedsBoard`]; nothing
    /// was written then.
    pub async fn dev_login(
        &self,
        email: &str,
        device: Device,
        replaced: Option<&[u8; 32]>,
        now: i64,
    ) -> anyhow::Result<Option<NewSession>> {
        let mut tx = self.pool.begin().await?;
        let Some((user_id, created)) = account_of_email(&mut tx, email, now).await? else {
            tx.rollback().await?;
            return Ok(None);
        };
        let proof = Proof::Dev;
        let session =
            start_session(&mut tx, &user_id, created, proof, device, replaced, now).await?;
        tx.commit().await?;
        Ok(Some(session))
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

    /// Stores a passkey that `session` registered: at most [`MAX_PASSKEYS`] per user (counted
    /// under the user's row lock, so two registrations cannot both take the last place), and
    /// a credential id once per user. Its notice says whether it is the account's first second
    /// factor, which the same lock makes exact.
    ///
    /// The session has proven the passkey by registering it: its row says so from here on,
    /// unless its login proved a second factor already. The account's other sessions that
    /// proved none are no logins once the account has a second factor (SQL
    /// `session_is_login`), and are ended here, with the passkey, so that their open editors
    /// can be closed at once. A session that is no login any more under the user's row lock
    /// registers nothing ([`RegisterProblem::NoLogin`]): of two sessions that each bring the
    /// account its first passkey, the second was ended by the first.
    ///
    /// The lock and the count are two statements on purpose: under READ COMMITTED a statement
    /// reads the snapshot it took when it started, so a count in the statement that waits for
    /// the lock would still see the passkeys from before the wait, and every waiting
    /// registration would take the same last place. The count after the lock takes a snapshot
    /// of its own, which holds every registration that held it before.
    pub async fn register_passkey(
        &self,
        user_id: &str,
        session: SessionRef,
        passkey: &Passkey,
        name: &str,
        now: i64,
    ) -> anyhow::Result<Result<RegisteredPasskey, RegisterProblem>> {
        let mut tx = self.pool.begin().await?;
        sqlx::query!("SELECT _id FROM users WHERE _id = $1 FOR UPDATE", user_id)
            .fetch_one(&mut *tx)
            .await?;
        let counted = sqlx::query!(
            r#"
            SELECT (SELECT count(*) FROM webauthn_credentials WHERE user_id = $1) AS "passkeys!",
                EXISTS (
                    SELECT FROM sessions s
                    WHERE s.id = $2 AND s.user_id = $1 AND session_is_login(s, $3)
                ) AS "is_login!",
                has_second_factor($1) AS "had_second_factor!"
            "#,
            user_id,
            session.id,
            now
        )
        .fetch_one(&mut *tx)
        .await?;
        if !counted.is_login {
            tx.rollback().await?;
            return Ok(Err(RegisterProblem::NoLogin));
        }
        if counted.passkeys >= MAX_PASSKEYS {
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
        sqlx::query!(
            r#"
            UPDATE sessions
            SET second_factor = 'Passkey', second_factor_at = $3, credential_id = $2
            WHERE id = $1 AND second_factor IS NULL
            "#,
            session.id,
            info.id,
            now
        )
        .execute(&mut *tx)
        .await?;
        let revoked_sessions = end_sessions_that_are_no_login(&mut tx, user_id, now).await?;
        // With the passkey, so no change goes untold.
        add_notice(
            &mut tx,
            user_id,
            &AccountChange::Passkey {
                change: super::mail::PasskeyChange::Added,
                name: info.name.clone(),
            },
            None,
            !counted.had_second_factor,
            now,
        )
        .await?;
        tx.commit().await?;
        Ok(Ok(RegisteredPasskey {
            info,
            revoked_sessions,
        }))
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

    /// Removes one of the user's passkeys for `session`, ends the sessions whose logins
    /// proved it (a lost device's session goes with its passkey), and notes the change for the
    /// notice mail, in one transaction.
    ///
    /// It also ends the account's sessions that proved no second factor. They are no logins
    /// while the account has a second factor (SQL `session_is_login`), and would be logins
    /// again with the mailbox alone once this passkey was the last one: a session made before
    /// the account had a second factor that an older server has kept alive, or one an older
    /// server made during a way back.
    ///
    /// The passkey's row is locked first, as a login with it locks it while it verifies: a
    /// login that holds it commits its session before the delete goes on, and the revoking
    /// statement after the lock takes a snapshot of its own (READ COMMITTED), which holds that
    /// session. Without the lock, the revoke would run before the login's session existed, and
    /// the delete's ON DELETE SET NULL would then leave that session live and without its
    /// passkey.
    ///
    /// Then the account's row, before any session's row: the order of a registration, which
    /// ends the same sessions under it. Under that row the session that deletes must still
    /// be a login ([`DeleteProblem::NoLogin`]): one that was ended since the request found it
    /// removes no second factor.
    pub async fn delete_passkey(
        &self,
        user_id: &str,
        session: SessionRef,
        id: &PasskeyId,
        now: i64,
    ) -> anyhow::Result<Result<DeletedPasskey, DeleteProblem>> {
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
            return Ok(Err(DeleteProblem::NotFound));
        }
        sqlx::query!("SELECT _id FROM users WHERE _id = $1 FOR UPDATE", user_id)
            .fetch_one(&mut *tx)
            .await?;
        let is_login = sqlx::query_scalar!(
            r#"
            SELECT EXISTS (
                SELECT FROM sessions s
                WHERE s.id = $2 AND s.user_id = $1 AND session_is_login(s, $3)
            ) AS "is_login!"
            "#,
            user_id,
            session.id,
            now
        )
        .fetch_one(&mut *tx)
        .await?;
        if !is_login {
            tx.rollback().await?;
            return Ok(Err(DeleteProblem::NoLogin));
        }
        // Before the delete, whose ON DELETE SET NULL forgets which sessions were its.
        let mut revoked_sessions = sqlx::query_scalar!(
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
        // Before the delete too: once the account has no second factor, nothing tells these
        // sessions from logins.
        revoked_sessions.extend(end_sessions_that_are_no_login(&mut tx, user_id, now).await?);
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
            false,
            now,
        )
        .await?;
        tx.commit().await?;
        Ok(Ok(DeletedPasskey {
            name,
            revoked_sessions,
        }))
    }

    // authenticator app ------------------------------------------------------------------

    /// When the user's Authenticator-App was confirmed by a code, for `GET /api/auth/totp/`;
    /// `None` if it has none that is confirmed: the condition of `second_factors`, so this is
    /// a time exactly when the account's second factors name `Totp`.
    pub async fn totp_confirmed_at(&self, user_id: &str) -> anyhow::Result<Option<i64>> {
        let confirmed_at = sqlx::query_scalar!(
            r#"
            SELECT confirmed_at AS "confirmed_at!" FROM totp_secrets
            WHERE user_id = $1 AND confirmed_at IS NOT NULL
            "#,
            user_id
        )
        .fetch_optional(&self.pool)
        .await?;
        Ok(confirmed_at)
    }

    /// Stores `secret` as the user's Authenticator-App that waits for its confirming code, in
    /// place of one that waits already. `false`, with nothing written, if the user has a
    /// confirmed one. One statement: of two setups at once the later one's secret is the one
    /// stored. A secret that is not confirmed is no second factor ([`second_factors`]).
    pub async fn start_totp_registration(
        &self,
        user_id: &str,
        secret: &totp::Secret,
        now: i64,
    ) -> anyhow::Result<bool> {
        let stored = sqlx::query_scalar!(
            r#"
            INSERT INTO totp_secrets (user_id, secret, created_at) VALUES ($1, $2, $3)
            ON CONFLICT (user_id) DO UPDATE
                SET secret = EXCLUDED.secret, created_at = EXCLUDED.created_at
                WHERE totp_secrets.confirmed_at IS NULL
            RETURNING id
            "#,
            user_id,
            &secret.as_bytes()[..],
            now
        )
        .fetch_optional(&self.pool)
        .await?;
        Ok(stored.is_some())
    }

    /// Confirms the Authenticator-App that waits for its code with `code`, typed in `session`:
    /// the step of the code is stored as the one last used (`claim_totp_step`), so this code
    /// logs nobody in, and the app is a second factor from here on.
    ///
    /// As a passkey's registration does: the session has proven the app by confirming it,
    /// unless its login proved a second factor already; the account's other sessions that
    /// proved none are no logins any more and end here, so their open editors can be closed
    /// at once; the notice says whether the app is the account's first second factor. A
    /// session that is no login under the account's row confirms nothing.
    ///
    /// `fresh_at` says whether the session's login is a full login of the last 15 minutes at a
    /// time: it is asked for the time the setup started, as a passkey's registration is asked
    /// for its ceremony's. The start asked it at that moment; so a setup started in time is
    /// finished also once the login has turned older, and a session that was too old then
    /// finishes none. That the session is still a login is asked at the finish's own time.
    ///
    /// The locks: the app's row, then the account's row, the order of a login
    /// ([`Self::change_login_email`]). Under the app's row two confirmations run one after the
    /// other, and the second finds the app confirmed ([`TotpFinishProblem::Exists`]): one
    /// notice. For the same reason the claim of the code's step cannot fail here.
    pub async fn finish_totp_registration(
        &self,
        user_id: &str,
        session: SessionRef,
        code: &totp::Code,
        fresh_at: impl FnOnce(i64) -> bool,
        now: i64,
    ) -> anyhow::Result<Result<Vec<i64>, TotpFinishProblem>> {
        let mut tx = self.pool.begin().await?;
        let app = sqlx::query!(
            r#"
            SELECT secret, created_at, confirmed_at, last_used_step FROM totp_secrets
            WHERE user_id = $1 FOR UPDATE
            "#,
            user_id
        )
        .fetch_optional(&mut *tx)
        .await?;
        let Some(app) = app else {
            tx.rollback().await?;
            return Ok(Err(TotpFinishProblem::NotWaiting));
        };
        let problem = if app.confirmed_at.is_some() {
            Some(TotpFinishProblem::Exists)
        } else if app.created_at + TOTP_PENDING_MS <= now {
            Some(TotpFinishProblem::NotWaiting)
        } else if !fresh_at(app.created_at) {
            Some(TotpFinishProblem::LoginTooOld)
        } else {
            None
        };
        if let Some(problem) = problem {
            tx.rollback().await?;
            return Ok(Err(problem));
        }
        let secret = totp::Secret::from_stored(&app.secret)
            .context("a stored secret of an Authenticator-App has another length")?;
        let Some(step) = totp::verify(&secret, code, now, app.last_used_step) else {
            tx.rollback().await?;
            return Ok(Err(TotpFinishProblem::WrongCode));
        };
        sqlx::query!("SELECT _id FROM users WHERE _id = $1 FOR UPDATE", user_id)
            .fetch_one(&mut *tx)
            .await?;
        let checked = sqlx::query!(
            r#"
            SELECT EXISTS (
                    SELECT FROM sessions s
                    WHERE s.id = $2 AND s.user_id = $1 AND session_is_login(s, $3)
                ) AS "is_login!",
                has_second_factor($1) AS "had_second_factor!"
            "#,
            user_id,
            session.id,
            now
        )
        .fetch_one(&mut *tx)
        .await?;
        if !checked.is_login {
            tx.rollback().await?;
            return Ok(Err(TotpFinishProblem::NoLogin));
        }
        anyhow::ensure!(
            claim_totp_step(&mut tx, user_id, step).await?,
            "the step of a code was claimed under the row lock of its Authenticator-App"
        );
        sqlx::query!(
            "UPDATE totp_secrets SET confirmed_at = $2 WHERE user_id = $1",
            user_id,
            now
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query!(
            r#"
            UPDATE sessions SET second_factor = 'Totp', second_factor_at = $2
            WHERE id = $1 AND second_factor IS NULL
            "#,
            session.id,
            now
        )
        .execute(&mut *tx)
        .await?;
        let revoked_sessions = end_sessions_that_are_no_login(&mut tx, user_id, now).await?;
        let first = !checked.had_second_factor;
        add_notice(
            &mut tx,
            user_id,
            &AccountChange::TotpAdded,
            None,
            first,
            now,
        )
        .await?;
        tx.commit().await?;
        Ok(Ok(revoked_sessions))
    }

    /// Removes the user's confirmed Authenticator-App for `session`, ends the sessions whose
    /// logins proved it or that confirmed it (`second_factor` 'Totp': a lost phone's sessions
    /// go with it) and the account's sessions that proved no second factor, and notes the
    /// change for the notice mail, in one transaction. Returns the sessions it ended.
    ///
    /// The shape of [`Self::delete_passkey`], for the same reasons: the app's row first, as a
    /// login with a code holds it while it checks the code (if the row existed at the login's
    /// lock statement, [`Self::login_with_magic_link`]), so a login that holds it commits its
    /// session before the revoking statement takes its snapshot; then the account's row,
    /// under which the session that removes must still be a login. It names no id that a
    /// thief would have to know, so that check is what stops a session that ended meanwhile.
    pub async fn delete_totp(
        &self,
        user_id: &str,
        session: SessionRef,
        now: i64,
    ) -> anyhow::Result<Result<Vec<i64>, DeleteProblem>> {
        let mut tx = self.pool.begin().await?;
        let locked = sqlx::query_scalar!(
            r#"
            SELECT 1 AS "one!" FROM totp_secrets
            WHERE user_id = $1 AND confirmed_at IS NOT NULL FOR UPDATE
            "#,
            user_id
        )
        .fetch_optional(&mut *tx)
        .await?;
        if locked.is_none() {
            tx.rollback().await?;
            return Ok(Err(DeleteProblem::NotFound));
        }
        sqlx::query!("SELECT _id FROM users WHERE _id = $1 FOR UPDATE", user_id)
            .fetch_one(&mut *tx)
            .await?;
        let is_login = sqlx::query_scalar!(
            r#"
            SELECT EXISTS (
                SELECT FROM sessions s
                WHERE s.id = $2 AND s.user_id = $1 AND session_is_login(s, $3)
            ) AS "is_login!"
            "#,
            user_id,
            session.id,
            now
        )
        .fetch_one(&mut *tx)
        .await?;
        if !is_login {
            tx.rollback().await?;
            return Ok(Err(DeleteProblem::NoLogin));
        }
        let mut revoked_sessions = sqlx::query_scalar!(
            r#"
            UPDATE sessions SET revoked_at = $2
            WHERE user_id = $1 AND second_factor = 'Totp' AND revoked_at IS NULL
            RETURNING id
            "#,
            user_id,
            now
        )
        .fetch_all(&mut *tx)
        .await?;
        // Before the delete: once the account has no second factor, nothing tells these
        // sessions from logins.
        revoked_sessions.extend(end_sessions_that_are_no_login(&mut tx, user_id, now).await?);
        sqlx::query!("DELETE FROM totp_secrets WHERE user_id = $1", user_id)
            .execute(&mut *tx)
            .await?;
        add_notice(
            &mut tx,
            user_id,
            &AccountChange::TotpRemoved,
            None,
            false,
            now,
        )
        .await?;
        tx.commit().await?;
        Ok(Ok(revoked_sessions))
    }

    // second factors ---------------------------------------------------------------------

    /// The second factors the account has (`second_factors` on a connection of the pool).
    pub async fn second_factors_of(&self, user_id: &str) -> anyhow::Result<Vec<SecondFactorKind>> {
        let mut connection = self.pool.acquire().await?;
        second_factors(&mut connection, user_id).await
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
    /// once. The interval does not hold back the notice of the account's first second factor
    /// (`first_second_factor`) nor that of a block of its codes (`TotpBlocked`): such a notice
    /// makes its recipient due once no mail to it is being sent or waits for its retry, and
    /// the notices that waited go along. The rows count as mailed only once the send succeeded
    /// ([`Self::notices_mailed`]); after a failed one ([`Self::notices_failed`]), or a claim
    /// that nobody finished, they are taken again, until they are given up.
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
                        SELECT FROM account_notices busy
                        WHERE busy.user_id = $1
                            AND busy.to_email IS NOT DISTINCT FROM waiting.to_email
                            AND busy.mailed_at IS NULL
                            AND (busy.claimed_at > $4 OR busy.next_try_at > $2)
                    )
                    AND (waiting.first_second_factor OR waiting.kind = 'TotpBlocked'
                        OR NOT EXISTS (
                            SELECT FROM account_notices recent
                            WHERE recent.user_id = $1
                                AND recent.to_email IS NOT DISTINCT FROM waiting.to_email
                                AND recent.mailed_at > $3
                        ))
                ORDER BY waiting.changed_at, waiting.id
                LIMIT 1
            )
            UPDATE account_notices n SET claimed_at = $2
            FROM due
            WHERE n.user_id = $1 AND n.mailed_at IS NULL
                AND n.to_email IS NOT DISTINCT FROM due.to_email
            RETURNING n.id, n.kind AS "kind: NoticeKind", n.detail, n.to_email, n.changed_at,
                n.first_second_factor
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
                    first_second_factor: row.first_second_factor,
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

    /// The accounts with notices waiting for a recipient none of whose notices is being sent
    /// and whose last failed mail is to be tried again ([`NoticeMail::retry_at`]), and whose
    /// last notice mail is at least [`NOTICE_INTERVAL_MS`] old or which waits with a notice
    /// the interval does not hold back ([`Self::take_account_notices`]).
    pub async fn users_with_due_notices(&self, now: i64) -> anyhow::Result<Vec<String>> {
        let users = sqlx::query_scalar!(
            r#"
            SELECT DISTINCT waiting.user_id FROM account_notices waiting
            WHERE waiting.mailed_at IS NULL
                AND NOT EXISTS (
                    SELECT FROM account_notices busy
                    WHERE busy.user_id = waiting.user_id
                        AND busy.to_email IS NOT DISTINCT FROM waiting.to_email
                        AND busy.mailed_at IS NULL
                        AND (busy.claimed_at > $2 OR busy.next_try_at > $3)
                )
                AND (waiting.first_second_factor OR waiting.kind = 'TotpBlocked'
                    OR NOT EXISTS (
                        SELECT FROM account_notices recent
                        WHERE recent.user_id = waiting.user_id
                            AND recent.to_email IS NOT DISTINCT FROM waiting.to_email
                            AND recent.mailed_at > $1
                    ))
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

    /// The owner gives an account another login email (`change-login-email`), in one transaction:
    /// the new address (already parsed by `parse_login_email`), unverified until a link to it is
    /// opened; links not yet used to the old address expire, so none of them makes a new account
    /// for it; the old address is told (`account_notices`); and, as `change` asks, every session
    /// ends, and every second factor goes, which the login email and the old address are told of.
    /// Sessions end in the database only: this runs outside the server, whose open editors notice
    /// within their periodic check (`EDITOR_CHECK_INTERVAL`).
    ///
    /// The order of the login's locks, which every transaction that takes more than one of
    /// them keeps: the account's passkeys (all of them in the order of their ids) and the row
    /// of its Authenticator-App; the advisory lock of the address (`magic_link:<address>`);
    /// the rows of links; the account's row; and only under it the rows of the account's
    /// sessions, for every transaction that writes more than one of them. A login by link
    /// takes all of them in this order ([`Self::login_with_magic_link`]). This takes the ones
    /// it needs in the same order: the passkeys and the Authenticator-App, then the links of
    /// the address, each before the account's row, and the sessions it ends after it. In
    /// another order, a login that holds a passkey, the app or a link while this holds the
    /// account would deadlock with it.
    ///
    /// What writes a session's row without its account's row writes that one row and then
    /// waits for no lock, so nothing waits for it in a circle: a logout, the end of one login
    /// by its id ([`Self::revoke_own_session`]) and the slide of a request, each a statement
    /// of its own, and a login that ends the session of its request's cookie, which can be
    /// another account's, as the last row it waits for. The
    /// hourly purge deletes rows of many accounts in one statement and waits for none of
    /// them: it leaves a row somebody holds to its next run ([`Self::purge_auth`]).
    pub async fn change_login_email(
        &self,
        user_id: &str,
        new_email: &str,
        change: LoginEmailChange,
        now: i64,
    ) -> anyhow::Result<LoginEmailChanged> {
        let mut tx = self.pool.begin().await?;
        // The account's passkeys and its Authenticator-App: the first locks of a login by
        // link, and the first lock of a passkey's delete and of the app's confirmation and
        // removal.
        sqlx::query!(
            "SELECT 1 AS one FROM webauthn_credentials WHERE user_id = $1 ORDER BY _id FOR UPDATE",
            user_id
        )
        .fetch_all(&mut *tx)
        .await?;
        sqlx::query!(
            "SELECT 1 AS one FROM totp_secrets WHERE user_id = $1 FOR UPDATE",
            user_id
        )
        .fetch_optional(&mut *tx)
        .await?;
        // The links of the address the account has now: the order of a login by link (it locks
        // its link, then takes the account). A login that holds its link finishes first,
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
        let mut authenticator_app_removed = false;
        if change.remove_second_factors {
            // The sessions that proved a second factor, and the rows of logins by a passkey
            // alone that still name theirs.
            sessions_revoked += sqlx::query!(
                r#"
                UPDATE sessions SET revoked_at = $2
                WHERE user_id = $1 AND (second_factor IS NOT NULL OR credential_id IS NOT NULL)
                    AND revoked_at IS NULL
                "#,
                user_id,
                now
            )
            .execute(&mut *tx)
            .await?
            .rows_affected();
            // As a delete of a factor does: with the last second factor gone, the sessions
            // that proved none would be logins again.
            sessions_revoked += end_sessions_that_are_no_login(&mut tx, user_id, now)
                .await?
                .len() as u64;
            passkeys_removed = sqlx::query!(
                "DELETE FROM webauthn_credentials WHERE user_id = $1",
                user_id
            )
            .execute(&mut *tx)
            .await?
            .rows_affected();
            authenticator_app_removed = sqlx::query_scalar!(
                r#"
                DELETE FROM totp_secrets WHERE user_id = $1
                RETURNING confirmed_at IS NOT NULL AS "confirmed!"
                "#,
                user_id
            )
            .fetch_optional(&mut *tx)
            .await?
            .unwrap_or(false);
            // Told to the login email the account has when the mail goes out, and to the old
            // address: if the board was misled, that is the member's mailbox.
            if passkeys_removed > 0 || authenticator_app_removed {
                let change = AccountChange::SecondFactorsRemoved;
                add_notice(&mut tx, user_id, &change, None, false, now).await?;
                if let Some(old) = &old_email {
                    add_notice(&mut tx, user_id, &change, Some(old), false, now).await?;
                }
            }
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
                false,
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
            authenticator_app_removed,
        })
    }

    // housekeeping -----------------------------------------------------------------------

    /// Removes sessions ended more than [`ENDED_SESSION_RETENTION_MS`](super::ENDED_SESSION_RETENTION_MS)
    /// ago (revoked or idle; the idle expiry is never after the absolute one), links older
    /// than a day, account notices mailed more than a day ago and Authenticator-Apps whose
    /// setup no code confirmed within [`TOTP_PENDING_MS`]. Hourly; expired ceremonies go every
    /// minute ([`Self::purge_ceremonies`]).
    ///
    /// A session's row that another transaction holds is skipped and goes with the next run,
    /// and so is an Authenticator-App's: a confirmation holds it while it waits for the
    /// account's row.
    /// The statements that end all sessions of an account, and a passkey's delete, which
    /// clears its sessions' `credential_id`, also write rows that ended long ago, under the
    /// account's row and in an order of their own; a purge that waited for one of those rows
    /// while it held another could deadlock with them.
    pub async fn purge_auth(&self, now: i64) -> anyhow::Result<Purged> {
        let sessions = sqlx::query!(
            r#"
            DELETE FROM sessions WHERE id IN (
                SELECT id FROM sessions WHERE LEAST(idle_expires_at, revoked_at) < $1
                FOR UPDATE SKIP LOCKED
            )
            "#,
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
        let pending_authenticator_apps = sqlx::query!(
            r#"
            DELETE FROM totp_secrets WHERE id IN (
                SELECT id FROM totp_secrets
                WHERE confirmed_at IS NULL AND created_at <= $1
                FOR UPDATE SKIP LOCKED
            )
            "#,
            now - TOTP_PENDING_MS
        )
        .execute(&self.pool)
        .await?
        .rows_affected();
        Ok(Purged {
            sessions,
            magic_links,
            notices,
            pending_authenticator_apps,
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

/// What became of the second factor a login gave ([`judge_second_factor`]).
enum Judged {
    /// The answer of this passkey of the account was accepted.
    Passkey(CheckedPasskey),
    /// The code was the Authenticator-App's, and its step is claimed.
    Totp,
    /// Wrong, and to be counted against the link. A wrong code is counted on the account's
    /// Authenticator-App already; `codes_blocked`: it was the one that blocks its codes.
    Wrong { codes_blocked: bool },
    /// A passkey's answer without a ceremony of this login. Nothing is counted: the caller
    /// rolls back.
    CeremonyInvalid,
    /// A code while the account's codes are blocked. Nothing is counted: the caller rolls
    /// back.
    TotpBlocked,
}

/// Judges the second factor `given` with the link `link_id` for its account `user_id`, in the
/// login's transaction, which holds the account's row. A wrong code is counted on the
/// account's Authenticator-App here, and the one that blocks its codes writes the notice of
/// the block; the caller commits both with the link's count.
///
/// A passkey's answer counts only for a ceremony that was started for this link (the take
/// asks for it) and for this account: the answer is verified against the passkeys the
/// ceremony holds, which are those of the account it was started for, so a ceremony of
/// another account would let that account's passkey answer for this one. A ceremony that is
/// taken is gone once the transaction commits, whatever its answer is worth; one that is
/// refused for its kind or its account is back with the caller's rollback.
async fn judge_second_factor(
    tx: &mut Transaction<'_, Postgres>,
    webauthn: &Webauthn,
    user_id: &str,
    link_id: i64,
    given: &GivenSecondFactor,
    now: i64,
) -> anyhow::Result<Judged> {
    match given {
        GivenSecondFactor::Passkey {
            ceremony_id,
            credential,
        } => {
            let ceremony = take_ceremony(tx, ceremony_id, None, Some(link_id), now).await?;
            let Some(ceremony) = ceremony.filter(|ceremony| {
                ceremony.kind == CeremonyKind::Authentication
                    && ceremony.user_id.as_deref() == Some(user_id)
            }) else {
                return Ok(Judged::CeremonyInvalid);
            };
            let state: PasskeyAuthentication = serde_json::from_value(ceremony.state)
                .context("the stored state of an assertion")?;
            let verify = |stored| accept_answer(webauthn, credential, &state, user_id, stored);
            let checked =
                check_passkey(tx, user_id, credential.get_credential_id(), now, verify).await?;
            Ok(match checked {
                Some(checked) => Judged::Passkey(checked),
                None => Judged::Wrong {
                    codes_blocked: false,
                },
            })
        }
        GivenSecondFactor::Totp(code) => {
            let app = sqlx::query!(
                r#"
                SELECT secret, last_used_step, failures, failures_since FROM totp_secrets
                WHERE user_id = $1 AND confirmed_at IS NOT NULL
                "#,
                user_id
            )
            .fetch_optional(&mut **tx)
            .await?;
            // No confirmed Authenticator-App: no code can be right, and there is no count
            // but the link's.
            let Some(app) = app else {
                return Ok(Judged::Wrong {
                    codes_blocked: false,
                });
            };
            let blocked = app.failures >= TOTP_FAILURES_PER_WINDOW
                && app
                    .failures_since
                    .is_some_and(|since| since + TOTP_FAILURE_WINDOW_MS > now);
            if blocked {
                return Ok(Judged::TotpBlocked);
            }
            let secret = totp::Secret::from_stored(&app.secret)
                .context("a stored secret of an Authenticator-App has another length")?;
            let claimed = match totp::verify(&secret, code, now, app.last_used_step) {
                Some(step) => claim_totp_step(tx, user_id, step).await?,
                None => false,
            };
            if claimed {
                return Ok(Judged::Totp);
            }
            // A wrong code, counted in the time that began with the first one; one after
            // that time begins the next count. A right code leaves the count as it is: it
            // ends with its time only, so however often the member logs in, nobody has more
            // wrong codes in that time than the limit. The one that brings the count to the
            // limit sets the block, and is told so in its answer and by the notice written
            // with it: a blocked code is not counted, so exactly one wrong code reaches the
            // limit in a time.
            let failures = sqlx::query_scalar!(
                r#"
                UPDATE totp_secrets
                SET failures = CASE WHEN failures_since + $3 > $2 THEN failures + 1 ELSE 1 END,
                    failures_since = CASE WHEN failures_since + $3 > $2 THEN failures_since
                        ELSE $2 END
                WHERE user_id = $1 AND confirmed_at IS NOT NULL
                RETURNING failures
                "#,
                user_id,
                now,
                TOTP_FAILURE_WINDOW_MS
            )
            .fetch_one(&mut **tx)
            .await?;
            let codes_blocked = failures >= TOTP_FAILURES_PER_WINDOW;
            if codes_blocked {
                add_notice(tx, user_id, &AccountChange::TotpBlocked, None, false, now).await?;
            }
            Ok(Judged::Wrong { codes_blocked })
        }
    }
}

/// Claims `step` as the step of the account's last accepted code: `true` if the step is after
/// every one claimed before. Two logins of one address run one after the other from the
/// lock of the address on (`magic_link:<address>`), so the second reads the step the first
/// claimed and finds its code used. The row lock of the Authenticator-App does not promise
/// that: a row made after a login's lock statement is not locked by it. A caller without
/// the lock of the address relies on the condition: of two that claim one step at the same
/// time, one changes the row. The confirmation of a setup ([`DB::finish_totp_registration`])
/// holds the app's row, which exists by then, from before it reads the step, so its claim
/// cannot fail, which it checks.
async fn claim_totp_step(tx: &mut PgConnection, user_id: &str, step: i64) -> anyhow::Result<bool> {
    let claimed = sqlx::query!(
        r#"
        UPDATE totp_secrets SET last_used_step = $2
        WHERE user_id = $1 AND (last_used_step IS NULL OR last_used_step < $2)
        "#,
        user_id,
        step
    )
    .execute(&mut *tx)
    .await?
    .rows_affected();
    Ok(claimed == 1)
}

/// Counts a wrong second factor on its link, and voids the link with the one that reaches
/// [`SECOND_FACTOR_FAILURES_PER_LINK`]: `voided_at` says why it is dead, and `expires_at`
/// ends it, also for a server that does not know `voided_at`. Returns whether this one
/// voided it.
async fn count_link_failure(tx: &mut PgConnection, link_id: i64, now: i64) -> anyhow::Result<bool> {
    let voided = sqlx::query_scalar!(
        r#"
        UPDATE magic_link_tokens
        SET second_factor_failures = second_factor_failures + 1,
            voided_at = CASE WHEN second_factor_failures + 1 >= $2 THEN $3::bigint END,
            expires_at = CASE WHEN second_factor_failures + 1 >= $2 THEN $3 ELSE expires_at END
        WHERE id = $1
        RETURNING voided_at IS NOT NULL AS "voided!"
        "#,
        link_id,
        SECOND_FACTOR_FAILURES_PER_LINK,
        now
    )
    .fetch_one(&mut *tx)
    .await?;
    Ok(voided)
}

/// Ends the session of a cookie ([`DB::revoke_session_of_cookie`]), on the caller's
/// connection.
async fn revoke_session_of_cookie(
    connection: &mut PgConnection,
    token_hash: &[u8; 32],
    now: i64,
) -> anyhow::Result<Option<i64>> {
    let revoked = sqlx::query_scalar!(
        "UPDATE sessions SET revoked_at = $2 WHERE token_hash = $1 AND revoked_at IS NULL \
         RETURNING id",
        &token_hash[..],
        now
    )
    .fetch_optional(&mut *connection)
    .await?;
    Ok(revoked)
}

/// The second factors the account has: `Passkey` if it has at least one passkey, `Totp` if a
/// code confirmed its Authenticator-App (a secret that is set up but not confirmed is none),
/// in the order the enum declares them, so `Passkey` before `Totp`. These two conditions must
/// agree with the SQL function `has_second_factor` (the migration of the second factor),
/// which is true exactly when this list is not empty; for a user that does not exist the list
/// is empty.
async fn second_factors(
    connection: &mut PgConnection,
    user_id: &str,
) -> anyhow::Result<Vec<SecondFactorKind>> {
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
    .fetch_all(&mut *connection)
    .await?;
    Ok(kinds)
}

/// Ends the account's live sessions that are no login (SQL `session_is_login`): while the
/// account has a second factor, those that proved none. Returns them, so their open editors
/// can be closed. Called once a second factor is stored (the sessions from before it end
/// with it) and before one is removed (none of them is a login again if it was the last).
async fn end_sessions_that_are_no_login(
    tx: &mut PgConnection,
    user_id: &str,
    now: i64,
) -> anyhow::Result<Vec<i64>> {
    let ended = sqlx::query_scalar!(
        r#"
        UPDATE sessions s SET revoked_at = $2
        WHERE s.user_id = $1 AND session_live(s, $2) AND NOT session_is_login(s, $2)
        RETURNING s.id
        "#,
        user_id,
        now
    )
    .fetch_all(&mut *tx)
    .await?;
    Ok(ended)
}

/// Writes a notice of `change` for the account (to `to_email`, else to its login email when
/// the mail goes out), in the caller's transaction, so the change and its notice are one.
/// `first_second_factor`: the change gives the account its first second factor, whose notice
/// does not wait for the interval ([`DB::take_account_notices`]).
async fn add_notice(
    tx: &mut PgConnection,
    user_id: &str,
    change: &AccountChange,
    to_email: Option<&str>,
    first_second_factor: bool,
    now: i64,
) -> anyhow::Result<()> {
    let (kind, detail) = change.to_row();
    sqlx::query!(
        r#"
        INSERT INTO account_notices (user_id, kind, detail, to_email, first_second_factor,
            changed_at)
        VALUES ($1, $2, $3, $4, $5, $6)
        "#,
        user_id,
        kind as NoticeKind,
        detail,
        to_email,
        first_second_factor,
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

/// The session of a login: the session of the request's cookie (`replaced`, the cookie's
/// token hash) ended, whatever it is worth as a login, and the new session stored with its
/// `proof`: the method, the second factor with `now` as the time it was proven (both columns
/// null without one), in `credential_id` the passkey that was the second factor, and what
/// `device` holds of the device the login was made on (null where it holds nothing). The
/// login time of the account is [`account_of_email`]'s to set.
async fn start_session(
    tx: &mut PgConnection,
    user_id: &str,
    created: bool,
    proof: Proof<'_>,
    device: Device,
    replaced: Option<&[u8; 32]>,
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
        Some(token_hash) => revoke_session_of_cookie(tx, token_hash, now).await?,
        None => None,
    };
    let Token { value, hash } = new_token();
    let expires_at = now + SESSION_IDLE_MS;
    let id = sqlx::query_scalar!(
        r#"
        INSERT INTO sessions (token_hash, user_id, method, credential_id, second_factor,
            second_factor_at, created_at, last_seen_at, idle_expires_at, absolute_expires_at,
            device_browser, device_os, device_kind)
        VALUES ($1, $2, $3, $4, $5, $6, $7, $7, $8, $9, $10, $11, $12)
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
        device.browser.map(Browser::label),
        device.os.map(Os::label),
        device.kind.map(DeviceKind::label),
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
            second_factor: second_factor.map(|kind| (kind, now)),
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

/// The helpers of this file on their own, where the routes that use them cannot show a rule:
/// the take of a ceremony for every kind of caller, the row lock of a passkey's check, the
/// claim of a code's step. The other tests of the store are in `tests/auth_store.rs`, those of
/// a login with a second factor in `tests/auth_second_factor.rs`.
#[cfg(test)]
mod tests {
    use super::super::webauthn::relying_party;
    use super::super::webauthn::tests::{counter_of, software_passkey, website};
    use super::super::{CEREMONY_LIFETIME_MS, T0};
    use super::*;
    use crate::test_schema::{in_a_schema_of_its_own, migrated, until_lock_waits};
    use std::sync::Arc;

    const EMAIL: &str = "anna@example.org";

    /// A login of [`EMAIL`] at `at`, in a transaction of its own.
    async fn logged_in(db: &DB, proof: Proof<'_>, at: i64) -> NewSession {
        let mut tx = db.pool.begin().await.unwrap();
        let (user_id, created) = account_of_email(&mut tx, EMAIL, at)
            .await
            .unwrap()
            .expect("the address needs no board");
        let session = start_session(
            &mut tx,
            &user_id,
            created,
            proof,
            Device::default(),
            None,
            at,
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        session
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
        let login = logged_in(db, link, T0).await;
        let registered = db
            .register_passkey(&login.user_id, login.session, passkey, "Handy", T0)
            .await
            .unwrap()
            .expect("the passkey is stored");
        (login.user_id, registered.info.id)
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

    /// The account of [`EMAIL`] with an Authenticator-App that counted `failures` wrong codes
    /// since [`T0`]: the user.
    async fn account_with_app(db: &DB, failures: i32) -> String {
        let link = Proof::Link {
            second_factor: None,
        };
        let user = logged_in(db, link, T0).await.user_id;
        sqlx::query(
            "INSERT INTO totp_secrets (user_id, secret, created_at, failures, failures_since) \
             VALUES ($1, $2, $3, $4, CASE WHEN $4 > 0 THEN $3 END)",
        )
        .bind(&user)
        .bind(&[7u8; 20][..])
        .bind(T0)
        .bind(failures)
        .execute(&db.pool)
        .await
        .unwrap();
        user
    }

    /// The step of the last accepted code, and the count of wrong ones with its start.
    async fn app_state(db: &DB) -> (Option<i64>, i32, Option<i64>) {
        sqlx::query_as("SELECT last_used_step, failures, failures_since FROM totp_secrets")
            .fetch_one(&db.pool)
            .await
            .unwrap()
    }

    /// A step is claimed once, and after it no step that is not later: a code of the claimed
    /// step or of one before it finds no row to change. A claim leaves the count of wrong
    /// codes as it is.
    #[tokio::test]
    async fn a_step_is_claimed_once_and_never_one_that_is_not_later() {
        in_a_schema_of_its_own(|options| async move {
            let db = migrated(options, 2).await;
            let user = account_with_app(&db, 3).await;
            assert_eq!(app_state(&db).await, (None, 3, Some(T0)));
            let mut connection = db.pool.acquire().await.unwrap();
            for (step, claimed, stored) in [
                (100, true, 100),
                (100, false, 100),
                (99, false, 100),
                (101, true, 101),
                (100, false, 101),
            ] {
                assert_eq!(
                    claim_totp_step(&mut connection, &user, step).await.unwrap(),
                    claimed,
                    "{step}"
                );
                assert_eq!(app_state(&db).await, (Some(stored), 3, Some(T0)), "{step}");
            }
            // An account without an Authenticator-App has no step to claim.
            let none = claim_totp_step(&mut connection, "nobody", 200).await;
            assert!(!none.unwrap());
        })
        .await;
    }

    /// Of two requests that claim the same step at once, one changes the row: the other waits
    /// for it, then asks its condition of the row as the first left it.
    #[tokio::test]
    async fn of_two_claims_of_one_step_at_once_one_gets_it() {
        in_a_schema_of_its_own(|options| async move {
            let db = Arc::new(migrated(options, 3).await);
            let user = account_with_app(&db, 0).await;
            let mut first = db.pool.begin().await.unwrap();
            assert!(claim_totp_step(&mut first, &user, 100).await.unwrap());
            let second = {
                let (db, user) = (db.clone(), user.clone());
                tokio::spawn(async move {
                    let mut tx = db.pool.begin().await.unwrap();
                    let claimed = claim_totp_step(&mut tx, &user, 100).await.unwrap();
                    tx.commit().await.unwrap();
                    claimed
                })
            };
            until_lock_waits(&db, 1, "the second claim").await;
            first.commit().await.unwrap();
            assert!(!second.await.unwrap());
            assert_eq!(app_state(&db).await, (Some(100), 0, None));
        })
        .await;
    }
}
