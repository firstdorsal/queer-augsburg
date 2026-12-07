//! The notice mails about changes to an account: a passkey or the Authenticator-App added or
//! removed, every second factor removed by the board, the account's codes blocked after too
//! many wrong ones (each to the login email), the login email changed by the owner (to the old
//! address). At most one mail per account and recipient every
//! [`NOTICE_INTERVAL_MS`](super::NOTICE_INTERVAL_MS). Every change is written with the change
//! itself (`account_notices`); a change while the recipient's last mail is recent waits, and
//! the housekeeping sends what waited in one mail once the interval is over. So a burst of
//! changes is one mail. Two changes do not wait for the interval, and take what waits along:
//! the account's first second factor (whoever set it up can lock the member out until the
//! board removes it) and the block of its codes (a member with a wrong clock is told at once).
//!
//! A change counts as told only once its mail was sent: the changes are claimed for the mail,
//! and marked as mailed after the mailer sent it. A send that fails, or runs out of the mail
//! transport's time (`mail.timeoutSeconds`, which cancels it), gives them back for a later
//! try, the longer they waited the later ([`NoticeMail::retry_at`]). A claim nobody finished
//! (the server stopped while sending) is taken again once it is
//! [`NOTICE_CLAIM_MS`](super::NOTICE_CLAIM_MS) old, longer than any send may take. A change
//! whose mail did not go out within [`NOTICE_GIVE_UP_MS`](super::NOTICE_GIVE_UP_MS) is given
//! up and deleted at its next failure, at once if the recipient cannot be addressed at all. So
//! no change, an added passkey above all, goes untold for a mail server that is away for less
//! than a day, and none is tried for good.
//!
//! At least once, not exactly once: the same notice can go out twice when
//! - the mail server accepted a mail whose answer the client never read (it timed out, or the
//!   connection was lost after the message's end), and it is tried again;
//! - marking the notices as mailed fails after the send (a database error);
//! - the server stops between the send and its mark.
//!
//! The mail is handed to the mailer when its notices are claimed ([`start_notices`]); the send
//! and its mark run in a task of their own, so a slow mail server holds up neither the
//! housekeeping's other work (the ceremony purge) nor another account's notice.
//!
//! The notices never touch the server's mail budget (`rate_limit.rs`): only the account's own
//! session, a wrong code given with its link, or the owner causes one. The interval bounds
//! them per recipient, the two that do not wait by their own bounds
//! ([`NOTICE_INTERVAL_MS`](super::NOTICE_INTERVAL_MS)).

use super::mail::{failure_kind, notice_mail};
use super::store::{NoticeMail, NoticeRetry};
use super::{AuthContext, MINUTE_MS};
use crate::db::DB;
use futures_util::future::BoxFuture;
use std::sync::Arc;
use tokio::task::JoinHandle;

/// Whether the mailer can address a mail to `to` at all: `utils::SmtpMail` parses the
/// recipient as a `Mailbox` before it connects. A login email that cannot be parsed (the
/// database only asks for a folded, non-empty one) can never be mailed.
fn mailable(to: &str) -> bool {
    to.parse::<lettre::message::Mailbox>().is_ok()
}

/// What becomes of claimed notices, decided when they are claimed.
enum Delivery {
    /// The account has no login email (removed by hand): nobody to tell.
    Nobody,
    /// The recipient cannot be addressed.
    Unaddressable,
    /// The mail, handed to the mailer.
    Sending(BoxFuture<'static, anyhow::Result<()>>),
}

/// Hands the mail of claimed notices to the mailer now, then sends and marks it in a task of
/// its own. Resolves to whether the mail went out; dropping the handle leaves the send
/// running.
fn start_delivery(db: Arc<DB>, auth: &AuthContext, taken: NoticeMail) -> JoinHandle<bool> {
    let delivery = match &taken.to {
        None => Delivery::Nobody,
        Some(to) if !mailable(to) => Delivery::Unaddressable,
        Some(to) => Delivery::Sending(auth.mailer().send(notice_mail(
            to,
            auth.ui_origin_text(),
            &taken.notices,
        ))),
    };
    tokio::spawn(async move {
        let user_id = taken.user_id.clone();
        finish_delivery(&db, taken, delivery)
            .await
            .unwrap_or_else(|e| {
                eprintln!("auth: account notice for {user_id} failed: {e:#}");
                false
            })
    })
}

/// Sends the mail and marks the notices mailed, or leaves them to
/// [`crate::db::DB::notices_failed`]. Returns whether the mail went out.
async fn finish_delivery(db: &DB, taken: NoticeMail, delivery: Delivery) -> anyhow::Result<bool> {
    let retry = match delivery {
        Delivery::Nobody => {
            db.notices_mailed(&taken).await?;
            return Ok(false);
        }
        Delivery::Unaddressable => {
            eprintln!("auth: account notice not sent (address)");
            NoticeRetry::Never
        }
        Delivery::Sending(sending) => match sending.await {
            Ok(()) => {
                db.notices_mailed(&taken).await?;
                return Ok(true);
            }
            // Tried again, whatever the kind: a permanent SMTP answer too, since a 5xx can be
            // the server's own (a refused login after a password change, a refused sender),
            // which the owner fixes within the day, and a late notice beats none. The kind only
            // in the log: an SMTP answer can quote the address.
            Err(e) => {
                eprintln!("auth: account notice mail failed ({})", failure_kind(&e));
                NoticeRetry::Later
            }
        },
    };
    let failed = db.notices_failed(&taken, retry).await?;
    if failed.given_up > 0 {
        eprintln!(
            "auth: account notice given up ({} changes not told)",
            failed.given_up
        );
    }
    if failed.waiting > 0 {
        eprintln!(
            "auth: account notice tried again in {} minutes",
            (taken.retry_at() - taken.claimed_at) / MINUTE_MS
        );
    }
    Ok(false)
}

/// Claims what waits for `user_id`, a mail per recipient that is due, and hands each mail to
/// the mailer before it returns ([`start_delivery`]). A recipient whose last mail is too
/// recent, is being sent or failed a moment ago waits for [`start_due_notices`]. Returns the
/// started sends.
pub async fn start_notices(
    db: &Arc<DB>,
    auth: &AuthContext,
    user_id: &str,
    now: i64,
) -> anyhow::Result<Vec<JoinHandle<bool>>> {
    let mut sends = Vec::new();
    // Each take claims one recipient's notices, which are then no longer due.
    while let Some(taken) = db.take_account_notices(user_id, now).await? {
        sends.push(start_delivery(db.clone(), auth, taken));
    }
    Ok(sends)
}

/// [`start_notices`] for every account that is due. Returns the started sends; an account
/// whose claim fails is logged and the others still get theirs.
pub async fn start_due_notices(
    db: &Arc<DB>,
    auth: &AuthContext,
    now: i64,
) -> anyhow::Result<Vec<JoinHandle<bool>>> {
    let users = db.users_with_due_notices(now).await?;
    let mut sends = Vec::with_capacity(users.len());
    for user_id in &users {
        match start_notices(db, auth, user_id, now).await {
            Ok(started) => sends.extend(started),
            Err(e) => eprintln!("auth: account notice for {user_id} failed: {e:#}"),
        }
    }
    Ok(sends)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::mail::{AccountChange, AccountNotice, PasskeyChange, RecordingMailer};
    use crate::auth::AuthSettings;
    use crate::config::{RateLimitConfig, WebOrigin};

    /// The mail of claimed notices is with the mailer once `start_delivery` returns, before its
    /// task ran (this runtime has one thread and the test does not yield), so whoever claimed
    /// them can tell at once what was sent. The database is never reached here.
    #[tokio::test(flavor = "current_thread")]
    async fn a_claimed_notice_is_handed_to_the_mailer_before_its_task_runs() {
        let mailer = Arc::new(RecordingMailer::default());
        let settings = AuthSettings {
            ui_origin: url::Url::parse("https://queer-augsburg.de").unwrap(),
            allowed_origins: vec![WebOrigin::parse("https://queer-augsburg.de").unwrap()],
            trusted_proxies: vec![],
            dev_enabled: false,
            legacy_routes: false,
            limits: RateLimitConfig::default(),
        };
        let auth = AuthContext::builder(settings, mailer.clone())
            .build()
            .unwrap();
        let unreachable = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://nobody@[::1]:1/none")
            .unwrap();
        let taken = NoticeMail {
            user_id: "u".to_string(),
            to: Some("anna@example.org".to_string()),
            notices: vec![AccountNotice {
                change: AccountChange::Passkey {
                    change: PasskeyChange::Added,
                    name: "Handy".to_string(),
                },
                at_ms: 0,
                first_second_factor: false,
            }],
            ids: vec![1],
            claimed_at: 0,
        };
        let send = start_delivery(Arc::new(DB::new(unreachable)), &auth, taken);
        let mails = mailer.mails();
        assert_eq!(mails.len(), 1);
        assert_eq!(mails[0].to, "anna@example.org");
        assert!(mails[0].text.contains("„Handy“"));
        send.abort();
    }

    /// What `utils::SmtpMail` refuses before it connects is what is given up at once.
    #[test]
    fn only_what_the_mailer_cannot_address_is_given_up_at_once() {
        assert!(mailable("anna@example.org"));
        assert!(mailable("jürgen@bücher.example"));
        for unusable in [
            "a@@example.org",
            "anna",
            "anna @example.org",
            "@example.org",
        ] {
            assert!(!mailable(unusable), "{unusable}");
        }
    }
}
