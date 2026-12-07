//! The mails of the login: the link, and a notice when a second factor is added or removed
//! (a passkey, the Authenticator-App, all of them by the board), when the account's codes are
//! blocked, or when the login email is changed. Sent after the answer, in the background, so
//! neither the answer's status nor its timing tells whether a mail went out.

use super::{HOUR_MS, MAGIC_LINK_LIFETIME_MS, TOTP_FAILURES_PER_WINDOW, TOTP_FAILURE_WINDOW_MS};
use crate::utils::{MailTimedOut, SmtpMail};
use askama::Template;
use chrono::TimeZone;
use futures_util::future::BoxFuture;
use std::sync::Arc;
#[cfg(any(test, feature = "test-support"))]
use std::sync::{Mutex, PoisonError};
use url::Url;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mail {
    pub to: String,
    pub subject: String,
    pub text: String,
    pub html: String,
}

/// Where the mails go: [`SmtpMailers`] in production, [`LogMailer`] on a dev server with
/// `dev.logMail`, `RecordingMailer` in the tests (feature `test-support`).
pub trait Mailer: Send + Sync {
    /// Takes `mail` when called, before the returned future runs: whoever decided to send it
    /// has handed it over once this returns. The future sends it and ends within the
    /// transport's timeout.
    fn send(&self, mail: Mail) -> BoxFuture<'static, anyhow::Result<()>>;
}

/// The server's mailers over its one SMTP transport (`utils::SmtpMail`, built by `main`):
/// `login` for the login's links and account notices, over the connections the transport keeps
/// for them (`SmtpMail::send_login`); `member` for the mails confirming saved member data,
/// over the others' (`SmtpMail::send`). Any account can have the server send the latter, so
/// they must never take a connection the login's mails wait for. `main` gives `login` to the
/// login and `AppState::new` keeps `member`; this is the only place that picks the connections.
pub struct SmtpMailers {
    pub login: Arc<dyn Mailer>,
    pub member: Arc<dyn Mailer>,
}

impl SmtpMailers {
    pub fn new(smtp: Arc<SmtpMail>) -> Self {
        Self {
            login: Arc::new(SmtpMailer {
                smtp: smtp.clone(),
                login: true,
            }),
            member: Arc::new(SmtpMailer { smtp, login: false }),
        }
    }
}

/// Mails through the server's one SMTP transport, the login's over the connections the
/// transport keeps for them ([`SmtpMailers`]).
struct SmtpMailer {
    smtp: Arc<SmtpMail>,
    login: bool,
}

impl Mailer for SmtpMailer {
    fn send(&self, mail: Mail) -> BoxFuture<'static, anyhow::Result<()>> {
        let smtp = self.smtp.clone();
        let login = self.login;
        Box::pin(async move {
            if login {
                smtp.send_login(&mail.to, &mail.subject, mail.text, mail.html)
                    .await
            } else {
                smtp.send(&mail.to, &mail.subject, mail.text, mail.html)
                    .await
            }
        })
    }
}

/// Prints subject and text, the link included, to stdout. Only with `dev.enabled` and
/// `dev.logMail` (the config refuses `logMail` alone), so the link flow runs locally without
/// a mail server.
pub struct LogMailer;

impl Mailer for LogMailer {
    fn send(&self, mail: Mail) -> BoxFuture<'static, anyhow::Result<()>> {
        println!(
            "auth: dev mail (not sent)\nSubject: {}\n\n{}",
            mail.subject, mail.text
        );
        Box::pin(async { Ok(()) })
    }
}

/// Keeps every mail it is handed, in the order it was handed them, for the tests. A mail is
/// kept when [`Mailer::send`] is called, so a test sees every mail its request decided to
/// send as soon as the answer is there.
#[cfg(any(test, feature = "test-support"))]
#[derive(Default)]
pub struct RecordingMailer {
    mails: Mutex<Vec<Mail>>,
}

#[cfg(any(test, feature = "test-support"))]
impl RecordingMailer {
    pub fn mails(&self) -> Vec<Mail> {
        self.mails
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Mailer for RecordingMailer {
    fn send(&self, mail: Mail) -> BoxFuture<'static, anyhow::Result<()>> {
        self.mails
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(mail);
        Box::pin(async { Ok(()) })
    }
}

/// Hands `mail` to `mailer` now and sends it in a task of its own. A failure is logged as its
/// kind only: an SMTP answer can quote the address.
pub fn send_in_background(mailer: &dyn Mailer, mail: Mail, what: &'static str) {
    let sending = mailer.send(mail);
    tokio::spawn(async move {
        if let Err(e) = sending.await {
            eprintln!("auth: {what} mail failed ({})", failure_kind(&e));
        }
    });
}

pub(crate) fn failure_kind(error: &anyhow::Error) -> &'static str {
    for cause in error.chain() {
        if let Some(smtp) = cause.downcast_ref::<lettre::transport::smtp::Error>() {
            return if smtp.is_timeout() {
                "smtp timeout"
            } else if smtp.is_tls() {
                "smtp tls"
            } else if smtp.is_permanent() {
                "smtp permanent"
            } else if smtp.is_transient() {
                "smtp transient"
            } else {
                "smtp"
            };
        }
        if cause.is::<MailTimedOut>() {
            return "timeout";
        }
        if cause.is::<lettre::address::AddressError>() {
            return "address";
        }
    }
    "other"
}

const MAGIC_LINK_SUBJECT: &str = "Dein Anmeldelink für Queer Augsburg";
const PASSKEY_ADDED_SUBJECT: &str = "Neuer Passkey für dein Konto bei Queer Augsburg";
const PASSKEY_REMOVED_SUBJECT: &str = "Passkey von deinem Konto bei Queer Augsburg entfernt";
const PASSKEYS_CHANGED_SUBJECT: &str = "Passkeys deines Kontos bei Queer Augsburg geändert";
const LOGIN_EMAIL_CHANGED_SUBJECT: &str =
    "Anmelde-E-Mail-Adresse deines Kontos bei Queer Augsburg geändert";
const ACCOUNT_CHANGED_SUBJECT: &str = "Dein Konto bei Queer Augsburg wurde geändert";
const TOTP_ADDED_SUBJECT: &str = "Authenticator-App für dein Konto bei Queer Augsburg eingerichtet";
const TOTP_REMOVED_SUBJECT: &str = "Authenticator-App von deinem Konto bei Queer Augsburg entfernt";
const SECOND_FACTORS_REMOVED_SUBJECT: &str =
    "Zweiter Schritt der Anmeldung bei Queer Augsburg vom Vorstand entfernt";
const TOTP_BLOCKED_SUBJECT: &str = "Codes deiner Authenticator-App für Queer Augsburg gesperrt";

/// The text and the HTML part of a mail, both with the same fields. The HTML part escapes
/// every value; the text part takes them as they are.
macro_rules! mail_parts {
    ($text:ident = $text_path:tt, $html:ident = $html_path:tt { $($field:ident: $ty:ty),* $(,)? }) => {
        #[derive(Template)]
        #[template(path = $text_path, config = "src/auth/mail/askama.toml")]
        struct $text {
            $($field: $ty),*
        }

        #[derive(Template)]
        #[template(path = $html_path, config = "src/auth/mail/askama.toml")]
        struct $html {
            $($field: $ty),*
        }
    };
}

mail_parts!(MagicLinkText = "magic_link.txt", MagicLinkHtml = "magic_link.html" {
    link: String,
    minutes: i64,
});
mail_parts!(PasskeyAddedText = "passkey_added.txt", PasskeyAddedHtml = "passkey_added.html" {
    date: String,
    time: String,
    name: String,
    ui_origin: String,
    first: bool,
});
mail_parts!(PasskeyRemovedText = "passkey_removed.txt", PasskeyRemovedHtml = "passkey_removed.html" {
    date: String,
    time: String,
    name: String,
    ui_origin: String,
});
mail_parts!(LoginEmailChangedText = "login_email_changed.txt", LoginEmailChangedHtml = "login_email_changed.html" {
    date: String,
    time: String,
    ui_origin: String,
    factors_removed: bool,
});
mail_parts!(PasskeysChangedText = "passkeys_changed.txt", PasskeysChangedHtml = "passkeys_changed.html" {
    changes: Vec<ChangeLine>,
    ui_origin: String,
    first: bool,
});
mail_parts!(AccountChangedText = "account_changed.txt", AccountChangedHtml = "account_changed.html" {
    changes: Vec<ChangeLine>,
    ui_origin: String,
    first: bool,
    blocked: bool,
    hours: i64,
});

/// The text part of the notice of one change of the Authenticator-App or of all second
/// factors. Not by `mail_parts!`: only the HTML part has the subject, as its title.
#[derive(Template)]
#[template(
    path = "second_factor_changed.txt",
    config = "src/auth/mail/askama.toml"
)]
struct SecondFactorChangedText {
    what: SecondFactorWhat,
    first: bool,
    date: String,
    time: String,
    ui_origin: String,
    failures: i32,
    hours: i64,
}

#[derive(Template)]
#[template(
    path = "second_factor_changed.html",
    config = "src/auth/mail/askama.toml"
)]
struct SecondFactorChangedHtml {
    subject: &'static str,
    what: SecondFactorWhat,
    first: bool,
    date: String,
    time: String,
    ui_origin: String,
    failures: i32,
    hours: i64,
}

/// What a notice of `second_factor_changed.*` tells: a line per kind. The block names the
/// wrong codes that set it and the hours they are counted in (`failures`, `hours`).
#[derive(Clone, Copy)]
enum SecondFactorWhat {
    TotpAdded,
    TotpRemoved,
    SecondFactorsRemoved,
    TotpBlocked,
}

/// One line of a mail that lists several changes (`change.txt`, `change.html`).
#[derive(Clone)]
struct ChangeLine {
    date: String,
    time: String,
    what: What,
}

#[derive(Clone)]
enum What {
    Passkey { name: String, verb: &'static str },
    LoginEmail,
    TotpAdded,
    TotpRemoved,
    SecondFactorsRemoved,
    TotpBlocked,
}

fn mail(to: &str, subject: &str, text: impl Template, html: impl Template) -> Mail {
    Mail {
        to: to.to_string(),
        subject: subject.to_string(),
        text: text.to_string(),
        html: html.to_string(),
    }
}

/// The link mail: `verify_page` ([`VERIFY_PATH`] on the website, `AuthContext::verify_page`)
/// with the token in the fragment, which no server sees (not ours, not a mail scanner's
/// request log).
pub fn magic_link_mail(to: &str, verify_page: &Url, token: &str) -> Mail {
    let mut link = verify_page.clone();
    link.set_fragment(Some(&format!("token={token}")));
    let link = link.to_string();
    let minutes = MAGIC_LINK_LIFETIME_MS / super::MINUTE_MS;
    mail(
        to,
        MAGIC_LINK_SUBJECT,
        MagicLinkText {
            link: link.clone(),
            minutes,
        },
        MagicLinkHtml { link, minutes },
    )
}

/// The page of the website that uses a link.
pub const VERIFY_PATH: &str = "/login/verify";

/// Mirrors the Postgres enum `account_notice_kind` (table `account_notices`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, sqlx::Type)]
#[sqlx(type_name = "account_notice_kind")]
pub enum NoticeKind {
    PasskeyAdded,
    PasskeyRemoved,
    LoginEmailChanged,
    TotpAdded,
    TotpRemoved,
    SecondFactorsRemoved,
    TotpBlocked,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasskeyChange {
    Added,
    Removed,
}

/// What changed on an account.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AccountChange {
    /// A passkey, by its name at the change.
    Passkey { change: PasskeyChange, name: String },
    /// The owner gave the account another login email (`change-login-email`).
    LoginEmailChanged,
    /// The member set the Authenticator-App up: a code confirmed it.
    TotpAdded,
    /// The member removed the Authenticator-App.
    TotpRemoved,
    /// The board removed every passkey and the Authenticator-App
    /// (`change-login-email --remove-second-factors`).
    SecondFactorsRemoved,
    /// The wrong code that blocks the account's codes
    /// ([`TOTP_FAILURES_PER_WINDOW`](super::TOTP_FAILURES_PER_WINDOW)) was given.
    TotpBlocked,
}

impl AccountChange {
    /// The change of a row of `account_notices`; `None` for a passkey kind without its name,
    /// which the table's CHECK does not let in.
    pub fn from_row(kind: NoticeKind, detail: Option<String>) -> Option<Self> {
        let passkey =
            |change, name: Option<String>| name.map(|name| AccountChange::Passkey { change, name });
        match kind {
            NoticeKind::PasskeyAdded => passkey(PasskeyChange::Added, detail),
            NoticeKind::PasskeyRemoved => passkey(PasskeyChange::Removed, detail),
            NoticeKind::LoginEmailChanged => Some(AccountChange::LoginEmailChanged),
            NoticeKind::TotpAdded => Some(AccountChange::TotpAdded),
            NoticeKind::TotpRemoved => Some(AccountChange::TotpRemoved),
            NoticeKind::SecondFactorsRemoved => Some(AccountChange::SecondFactorsRemoved),
            NoticeKind::TotpBlocked => Some(AccountChange::TotpBlocked),
        }
    }

    /// The row's kind and detail.
    pub fn to_row(&self) -> (NoticeKind, Option<&str>) {
        match self {
            AccountChange::Passkey {
                change: PasskeyChange::Added,
                name,
            } => (NoticeKind::PasskeyAdded, Some(name)),
            AccountChange::Passkey {
                change: PasskeyChange::Removed,
                name,
            } => (NoticeKind::PasskeyRemoved, Some(name)),
            AccountChange::LoginEmailChanged => (NoticeKind::LoginEmailChanged, None),
            AccountChange::TotpAdded => (NoticeKind::TotpAdded, None),
            AccountChange::TotpRemoved => (NoticeKind::TotpRemoved, None),
            AccountChange::SecondFactorsRemoved => (NoticeKind::SecondFactorsRemoved, None),
            AccountChange::TotpBlocked => (NoticeKind::TotpBlocked, None),
        }
    }
}

/// One change of an account that a notice mail tells about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountNotice {
    pub change: AccountChange,
    pub at_ms: i64,
    /// The change gave the account its first second factor (`first_second_factor`): the mail
    /// says that every login needs the second step from now on, and that only the board can
    /// remove a factor the member did not set up.
    pub first_second_factor: bool,
}

/// The notice mail for the changes since the last one to its recipient (at most one such mail
/// every [`NOTICE_INTERVAL_MS`](super::NOTICE_INTERVAL_MS), but at once for a first second
/// factor and a block of the codes): one change is its own mail, several are listed in one,
/// oldest first.
pub fn notice_mail(to: &str, ui_origin: &str, notices: &[AccountNotice]) -> Mail {
    if let [notice] = notices {
        let (first, at_ms) = (notice.first_second_factor, notice.at_ms);
        let second_factor = |what| second_factor_mail(to, ui_origin, what, first, at_ms);
        return match &notice.change {
            AccountChange::Passkey { change, name } => {
                passkey_mail(to, ui_origin, *change, name, first, at_ms)
            }
            AccountChange::LoginEmailChanged => {
                login_email_changed_mail(to, ui_origin, false, at_ms)
            }
            AccountChange::TotpAdded => second_factor(SecondFactorWhat::TotpAdded),
            AccountChange::TotpRemoved => second_factor(SecondFactorWhat::TotpRemoved),
            AccountChange::SecondFactorsRemoved => {
                second_factor(SecondFactorWhat::SecondFactorsRemoved)
            }
            AccountChange::TotpBlocked => second_factor(SecondFactorWhat::TotpBlocked),
        };
    }
    // The old address of a change that also removed the second factors: its mail says both.
    let changed: Vec<&AccountNotice> = notices
        .iter()
        .filter(|notice| notice.change == AccountChange::LoginEmailChanged)
        .collect();
    if let [changed] = changed[..] {
        let rest_removed = notices.iter().all(|notice| {
            matches!(
                notice.change,
                AccountChange::LoginEmailChanged | AccountChange::SecondFactorsRemoved
            )
        });
        if rest_removed {
            return login_email_changed_mail(to, ui_origin, true, changed.at_ms);
        }
    }
    let changes: Vec<ChangeLine> = notices
        .iter()
        .map(|notice| {
            let (date, time) = berlin(notice.at_ms);
            let what = match &notice.change {
                AccountChange::Passkey { change, name } => What::Passkey {
                    name: name.clone(),
                    verb: match change {
                        PasskeyChange::Added => "hinzugefügt",
                        PasskeyChange::Removed => "entfernt",
                    },
                },
                AccountChange::LoginEmailChanged => What::LoginEmail,
                AccountChange::TotpAdded => What::TotpAdded,
                AccountChange::TotpRemoved => What::TotpRemoved,
                AccountChange::SecondFactorsRemoved => What::SecondFactorsRemoved,
                AccountChange::TotpBlocked => What::TotpBlocked,
            };
            ChangeLine { date, time, what }
        })
        .collect();
    let ui_origin = ui_origin.to_string();
    let first = first_factor_stands(notices);
    let only_passkeys = notices
        .iter()
        .all(|notice| matches!(notice.change, AccountChange::Passkey { .. }));
    if only_passkeys {
        mail(
            to,
            PASSKEYS_CHANGED_SUBJECT,
            PasskeysChangedText {
                changes: changes.clone(),
                ui_origin: ui_origin.clone(),
                first,
            },
            PasskeysChangedHtml {
                changes,
                ui_origin,
                first,
            },
        )
    } else {
        let blocked = notices
            .iter()
            .any(|notice| notice.change == AccountChange::TotpBlocked);
        let hours = TOTP_FAILURE_WINDOW_MS / HOUR_MS;
        mail(
            to,
            ACCOUNT_CHANGED_SUBJECT,
            AccountChangedText {
                changes: changes.clone(),
                ui_origin: ui_origin.clone(),
                first,
                blocked,
                hours,
            },
            AccountChangedHtml {
                changes,
                ui_origin,
                first,
                blocked,
                hours,
            },
        )
    }
}

/// Whether a mail of several changes says that the account has a second factor from now on:
/// one of them gave it its first, and a factor added from that change on is still there at the
/// mail's last change (the notice of the first one can wait for a mail in flight, and its
/// removal comes along). Replayed from the first such change: each passkey added and the app
/// set up, less what a later removal names; the board's removal of all clears them.
fn first_factor_stands(notices: &[AccountNotice]) -> bool {
    let Some(first) = notices.iter().position(|notice| notice.first_second_factor) else {
        return false;
    };
    let (mut passkeys, mut app) = (Vec::new(), false);
    for notice in &notices[first..] {
        match &notice.change {
            AccountChange::Passkey {
                change: PasskeyChange::Added,
                name,
            } => passkeys.push(name),
            AccountChange::Passkey {
                change: PasskeyChange::Removed,
                name,
            } => {
                if let Some(index) = passkeys.iter().position(|added| *added == name) {
                    passkeys.swap_remove(index);
                }
            }
            AccountChange::TotpAdded => app = true,
            AccountChange::TotpRemoved => app = false,
            AccountChange::SecondFactorsRemoved => (passkeys, app) = (Vec::new(), false),
            AccountChange::LoginEmailChanged | AccountChange::TotpBlocked => {}
        }
    }
    app || !passkeys.is_empty()
}

/// The notice of one change of the Authenticator-App or of all second factors. `first`: the
/// change gave the account its first second factor. `at_ms` is shown in Europe/Berlin.
fn second_factor_mail(
    to: &str,
    ui_origin: &str,
    what: SecondFactorWhat,
    first: bool,
    at_ms: i64,
) -> Mail {
    let (date, time) = berlin(at_ms);
    let subject = match what {
        SecondFactorWhat::TotpAdded => TOTP_ADDED_SUBJECT,
        SecondFactorWhat::TotpRemoved => TOTP_REMOVED_SUBJECT,
        SecondFactorWhat::SecondFactorsRemoved => SECOND_FACTORS_REMOVED_SUBJECT,
        SecondFactorWhat::TotpBlocked => TOTP_BLOCKED_SUBJECT,
    };
    let ui_origin = ui_origin.to_string();
    // The block names the wrong codes that set it and the time they are counted in, which is
    // the longest it lasts.
    let (failures, hours) = (TOTP_FAILURES_PER_WINDOW, TOTP_FAILURE_WINDOW_MS / HOUR_MS);
    mail(
        to,
        subject,
        SecondFactorChangedText {
            what,
            first,
            date: date.clone(),
            time: time.clone(),
            ui_origin: ui_origin.clone(),
            failures,
            hours,
        },
        SecondFactorChangedHtml {
            subject,
            what,
            first,
            date,
            time,
            ui_origin,
            failures,
            hours,
        },
    )
}

/// The notice to the old login email that the owner gave the account another one;
/// `factors_removed`: and removed its second factors with the change.
pub fn login_email_changed_mail(
    to: &str,
    ui_origin: &str,
    factors_removed: bool,
    at_ms: i64,
) -> Mail {
    let (date, time) = berlin(at_ms);
    mail(
        to,
        LOGIN_EMAIL_CHANGED_SUBJECT,
        LoginEmailChangedText {
            date: date.clone(),
            time: time.clone(),
            ui_origin: ui_origin.to_string(),
            factors_removed,
        },
        LoginEmailChangedHtml {
            date,
            time,
            ui_origin: ui_origin.to_string(),
            factors_removed,
        },
    )
}

/// Date and time of `at_ms` in Europe/Berlin, as the mails show them.
fn berlin(at_ms: i64) -> (String, String) {
    let at = chrono_tz::Europe::Berlin
        .timestamp_millis_opt(at_ms)
        .single()
        .unwrap_or_else(|| chrono_tz::Europe::Berlin.timestamp_millis_opt(0).unwrap());
    (
        at.format("%d.%m.%Y").to_string(),
        at.format("%H:%M").to_string(),
    )
}

/// The notice of one change to a passkey. `first`: the passkey added is the account's first
/// second factor. `at_ms` is shown in Europe/Berlin.
pub fn passkey_mail(
    to: &str,
    ui_origin: &str,
    change: PasskeyChange,
    name: &str,
    first: bool,
    at_ms: i64,
) -> Mail {
    let (date, time) = berlin(at_ms);
    let (name, ui_origin) = (name.to_string(), ui_origin.to_string());
    match change {
        PasskeyChange::Added => mail(
            to,
            PASSKEY_ADDED_SUBJECT,
            PasskeyAddedText {
                date: date.clone(),
                time: time.clone(),
                name: name.clone(),
                ui_origin: ui_origin.clone(),
                first,
            },
            PasskeyAddedHtml {
                date,
                time,
                name,
                ui_origin,
                first,
            },
        ),
        PasskeyChange::Removed => mail(
            to,
            PASSKEY_REMOVED_SUBJECT,
            PasskeyRemovedText {
                date: date.clone(),
                time: time.clone(),
                name: name.clone(),
                ui_origin: ui_origin.clone(),
            },
            PasskeyRemovedHtml {
                date,
                time,
                name,
                ui_origin,
            },
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn verify_page(ui_origin: &str) -> Url {
        Url::parse(ui_origin).unwrap().join(VERIFY_PATH).unwrap()
    }

    fn placeholders(text: &str) -> Vec<String> {
        regex::Regex::new(r"\{[a-z_]+\}")
            .unwrap()
            .find_iter(text)
            .map(|found| found.as_str().to_string())
            .collect()
    }

    #[test]
    fn the_link_goes_in_the_fragment_of_the_verify_page() {
        let mail = magic_link_mail(
            "anna@example.org",
            &verify_page("https://queer-augsburg.de"),
            "T0k3n",
        );
        assert_eq!(mail.to, "anna@example.org");
        assert_eq!(mail.subject, "Dein Anmeldelink für Queer Augsburg");
        let link = "https://queer-augsburg.de/login/verify#token=T0k3n";
        assert!(mail.text.contains(&format!("\n{link}\n")), "{}", mail.text);
        assert!(mail.html.contains(&format!("href=\"{link}\"")));
        assert!(mail.text.contains("gilt 10 Minuten und nur einmal"));
        assert!(mail.html.contains("gilt 10 Minuten und nur einmal"));
        // What the page asks after the link, for an account with a second factor too.
        for part in [&mail.text, &mail.html] {
            assert!(
                part.contains(
                    "Nach dem Öffnen bestätigst du die Anmeldung mit einem Klick und, wenn du \
                     einen zweiten Faktor eingerichtet hast, mit deinem Passkey oder einem Code."
                ),
                "{part}"
            );
        }
        assert!(placeholders(&mail.text).is_empty() && placeholders(&mail.html).is_empty());
    }

    /// The lifetime the link mail states is the constant's, in both parts.
    #[test]
    fn the_link_mail_states_the_links_lifetime() {
        assert_eq!(MAGIC_LINK_LIFETIME_MS, 10 * super::super::MINUTE_MS);
        let link = "https://x.de/login/verify#token=t".to_string();
        let text = MagicLinkText {
            link: link.clone(),
            minutes: 7,
        }
        .to_string();
        let html = MagicLinkHtml { link, minutes: 7 }.to_string();
        assert!(text.contains("Der Link gilt 7 Minuten"), "{text}");
        assert!(html.contains("Der Link gilt 7 Minuten"), "{html}");
    }

    #[test]
    fn passkey_notices_show_berlin_time_and_escape_the_name_in_html() {
        // 2026-11-13 12:34 UTC is 13:34 in Berlin (winter time).
        let at = 1_794_573_240_000;
        let name = "<b>Anna's</b> & \"Co\" {date}";
        for (change, subject, verb) in [
            (
                PasskeyChange::Added,
                "Neuer Passkey für dein Konto bei Queer Augsburg",
                "hinzugefügt",
            ),
            (
                PasskeyChange::Removed,
                "Passkey von deinem Konto bei Queer Augsburg entfernt",
                "entfernt",
            ),
        ] {
            let mail = passkey_mail(
                "anna@example.org",
                "https://queer-augsburg.de",
                change,
                name,
                false,
                at,
            );
            assert_eq!(mail.subject, subject);
            assert!(
                mail.text.contains(&format!(
                    "am 13.11.2026 um 13:34 Uhr der Passkey „{name}“ {verb}"
                )),
                "{}",
                mail.text
            );
            assert!(mail
                .html
                .contains("„&#60;b&#62;Anna&#39;s&#60;/b&#62; &#38; &#34;Co&#34; {date}“"));
            assert!(!mail.html.contains("<b>Anna"));
            assert!(mail.text.contains("https://queer-augsburg.de/login"));
            assert!(mail.text.contains("https://queer-augsburg.de/ich"));
            // The name's `{date}` is text, the templates' own placeholders are all gone.
            assert_eq!(placeholders(&mail.text), ["{date}"]);
            assert_eq!(placeholders(&mail.html), ["{date}"]);
        }
        let removed = passkey_mail(
            "a@b.de",
            "https://x.de",
            PasskeyChange::Removed,
            "n",
            false,
            at,
        );
        assert!(!removed.text.contains("lösche den Passkey"));
    }

    /// The changes since the last notice mail go out in one, each named; a single change
    /// keeps its own mail.
    #[test]
    fn several_passkey_changes_are_one_mail_that_names_each() {
        let at = 1_794_573_240_000;
        let notice = |change, name: &str, minutes: i64| AccountNotice {
            change: AccountChange::Passkey {
                change,
                name: name.to_string(),
            },
            at_ms: at + minutes * 60_000,
            first_second_factor: false,
        };
        let one = [notice(PasskeyChange::Added, "Laptop", 0)];
        assert_eq!(
            notice_mail("a@b.de", "https://x.de", &one),
            passkey_mail(
                "a@b.de",
                "https://x.de",
                PasskeyChange::Added,
                "Laptop",
                false,
                at
            )
        );
        let several = [
            notice(PasskeyChange::Added, "<i>Fremd</i> {ui_origin}", 0),
            notice(PasskeyChange::Removed, "Laptop", 2),
            notice(PasskeyChange::Added, "Handy", 3),
        ];
        let mail = notice_mail("anna@example.org", "https://queer-augsburg.de", &several);
        assert_eq!(mail.to, "anna@example.org");
        assert_eq!(
            mail.subject,
            "Passkeys deines Kontos bei Queer Augsburg geändert"
        );
        assert!(
            mail.text.contains(
                "Folgendes geändert:\n\n\
                 - am 13.11.2026 um 13:34 Uhr: Passkey „<i>Fremd</i> {ui_origin}“ hinzugefügt\n\
                 - am 13.11.2026 um 13:36 Uhr: Passkey „Laptop“ entfernt\n\
                 - am 13.11.2026 um 13:37 Uhr: Passkey „Handy“ hinzugefügt\n\n"
            ),
            "{}",
            mail.text
        );
        assert!(mail
            .text
            .contains("https://queer-augsburg.de/ich jeden Passkey"));
        assert!(mail.html.contains(
            "<ul><li>am 13.11.2026 um 13:34 Uhr: Passkey „&#60;i&#62;Fremd&#60;/i&#62; {ui_origin}“ \
             hinzugefügt</li><li>am 13.11.2026 um 13:36 Uhr: Passkey „Laptop“ entfernt</li>\
             <li>am 13.11.2026 um 13:37 Uhr: Passkey „Handy“ hinzugefügt</li></ul>"
        ));
        assert!(!mail.html.contains("<i>Fremd"));
        assert!(mail
            .html
            .contains("<a href=\"https://queer-augsburg.de/login\">"));
        // A name's `{ui_origin}` is text; the templates' own placeholders are all gone.
        assert_eq!(placeholders(&mail.text), ["{ui_origin}"]);
        assert_eq!(placeholders(&mail.html), ["{ui_origin}"]);
    }

    #[test]
    fn a_changed_login_email_is_told_to_the_old_address_alone_or_in_a_list() {
        let at = 1_794_573_240_000;
        let changed = AccountNotice {
            change: AccountChange::LoginEmailChanged,
            at_ms: at,
            first_second_factor: false,
        };
        let mail = notice_mail(
            "alt@example.org",
            "https://queer-augsburg.de",
            std::slice::from_ref(&changed),
        );
        assert_eq!(
            mail,
            login_email_changed_mail("alt@example.org", "https://queer-augsburg.de", false, at)
        );
        assert_eq!(mail.to, "alt@example.org");
        assert_eq!(
            mail.subject,
            "Anmelde-E-Mail-Adresse deines Kontos bei Queer Augsburg geändert"
        );
        assert!(
            mail.text
                .contains("wurde am 13.11.2026 um 13:34 Uhr geändert"),
            "{}",
            mail.text
        );
        // The mail says what a link to this address does from now on (it logs in, into a new
        // account: `tests/login_email_change.rs`), not that the address cannot log in.
        for part in [&mail.text, &mail.html] {
            assert!(
                part.contains(
                    "nicht mehr in dieses Konto: Ein Anmeldelink an sie würde ein neues, leeres \
                     Konto anlegen."
                ),
                "{part}"
            );
            assert!(!part.contains("nicht mehr anmelden"), "{part}");
        }
        assert!(mail.text.contains(
            "Mit dieser Adresse kommst du unter https://queer-augsburg.de nicht mehr in dieses"
        ));
        assert!(placeholders(&mail.text).is_empty() && placeholders(&mail.html).is_empty());
        let removed = AccountNotice {
            change: AccountChange::Passkey {
                change: PasskeyChange::Removed,
                name: "<b>Handy</b>".to_string(),
            },
            at_ms: at + 60_000,
            first_second_factor: false,
        };
        let mail = notice_mail(
            "alt@example.org",
            "https://queer-augsburg.de",
            &[changed, removed],
        );
        assert_eq!(mail.subject, "Dein Konto bei Queer Augsburg wurde geändert");
        assert!(
            mail.text.contains(
                "- am 13.11.2026 um 13:34 Uhr: Anmelde-E-Mail-Adresse geändert\n\
                 - am 13.11.2026 um 13:35 Uhr: Passkey „<b>Handy</b>“ entfernt\n"
            ),
            "{}",
            mail.text
        );
        assert!(mail
            .html
            .contains("Passkey „&#60;b&#62;Handy&#60;/b&#62;“ entfernt"));
        assert!(placeholders(&mail.text).is_empty() && placeholders(&mail.html).is_empty());
    }

    #[test]
    fn a_notice_row_is_its_change_and_back() {
        for change in [
            AccountChange::Passkey {
                change: PasskeyChange::Added,
                name: "A".to_string(),
            },
            AccountChange::Passkey {
                change: PasskeyChange::Removed,
                name: "B".to_string(),
            },
            AccountChange::LoginEmailChanged,
            AccountChange::TotpAdded,
            AccountChange::TotpRemoved,
            AccountChange::SecondFactorsRemoved,
            AccountChange::TotpBlocked,
        ] {
            let (kind, detail) = change.to_row();
            assert_eq!(
                AccountChange::from_row(kind, detail.map(str::to_string)),
                Some(change.clone())
            );
        }
        assert_eq!(
            AccountChange::from_row(NoticeKind::PasskeyAdded, None),
            None
        );
    }

    /// The first sentence of the notice of an account's first second factor.
    const FIRST: &str = "Ab jetzt braucht jede Anmeldung diesen zweiten Schritt. Warst du das \
                         nicht, wende dich an den Vorstand: Nur er kann ihn wieder entfernen.";
    /// What a mail of several changes says before [`FIRST`].
    const LEAD: &str = "Damit ist für dein Konto ein zweiter Schritt bei der Anmeldung \
                        eingerichtet. Ab jetzt braucht jede Anmeldung";
    /// The block's advice, in its mail and in a mail of several changes alike.
    const USE_THE_PASSKEY: &str = "Prüfe, ob die Uhr deines Telefons richtig geht. Hast du \
                                   auch einen Passkey eingerichtet, verwende ihn bei der \
                                   Anmeldung; sonst wende dich an den Vorstand";

    fn notice(change: AccountChange, minutes: i64, first: bool) -> AccountNotice {
        AccountNotice {
            change,
            at_ms: 1_794_573_240_000 + minutes * 60_000,
            first_second_factor: first,
        }
    }

    fn passkey(change: PasskeyChange, name: &str) -> AccountChange {
        AccountChange::Passkey {
            change,
            name: name.to_string(),
        }
    }

    /// A mail's part as it reads: whitespace collapsed; of the HTML part the head (the
    /// subject as its title) and the link mail's button (the text part has the link) left
    /// out, a list item as the text part's "- ", the tags gone and the entities decoded.
    fn reading(part: &str, html: bool) -> String {
        let mut part = part.to_string();
        if html {
            for (pattern, by) in [
                (r"(?s)<head>.*</head>", ""),
                (r#"<a [^>]*style="[^"]*"[^>]*>Anmelden</a>"#, ""),
                ("<li>", "- "),
                ("</li>", " "),
                ("<[^>]*>", ""),
            ] {
                part = regex::Regex::new(pattern)
                    .unwrap()
                    .replace_all(&part, by)
                    .to_string();
            }
            part = regex::Regex::new("&#([0-9]+);")
                .unwrap()
                .replace_all(&part, |entity: &regex::Captures| {
                    char::from_u32(entity[1].parse().unwrap())
                        .unwrap()
                        .to_string()
                })
                .to_string();
        }
        part.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    /// Each change of the Authenticator-App and of all second factors is a mail of its own
    /// with its subject, its time in Berlin, and what to do: a first factor's says that every
    /// login needs the step and only the board removes it, another app's how to remove it,
    /// the board's removal who did it, without naming a kind of factor, the block the phone's
    /// clock, the passkey and the board.
    #[test]
    fn each_change_of_the_second_factors_has_its_own_mail() {
        let mail = |change, first| {
            notice_mail(
                "anna@example.org",
                "https://queer-augsburg.de",
                &[notice(change, 0, first)],
            )
        };
        for (change, first, subject, line, advice) in [
            (
                AccountChange::TotpAdded,
                true,
                "Authenticator-App für dein Konto bei Queer Augsburg eingerichtet",
                "zu deinem Konto bei Queer Augsburg wurde am 13.11.2026 um 13:34 Uhr eine \
                 Authenticator-App als zweiter Schritt bei der Anmeldung eingerichtet.",
                FIRST,
            ),
            (
                AccountChange::TotpAdded,
                false,
                "Authenticator-App für dein Konto bei Queer Augsburg eingerichtet",
                "zu deinem Konto bei Queer Augsburg wurde am 13.11.2026 um 13:34 Uhr eine \
                 Authenticator-App als zweiter Schritt bei der Anmeldung eingerichtet.",
                "entferne die Authenticator-App unter https://queer-augsburg.de/ich",
            ),
            (
                AccountChange::TotpRemoved,
                false,
                "Authenticator-App von deinem Konto bei Queer Augsburg entfernt",
                "von deinem Konto bei Queer Augsburg wurde am 13.11.2026 um 13:34 Uhr die \
                 Authenticator-App entfernt.",
                "wähle unter https://queer-augsburg.de/ich „Überall abmelden“",
            ),
            (
                AccountChange::SecondFactorsRemoved,
                false,
                "Zweiter Schritt der Anmeldung bei Queer Augsburg vom Vorstand entfernt",
                "der Vorstand hat am 13.11.2026 um 13:34 Uhr den zweiten Schritt bei der \
                 Anmeldung entfernt, den du für dein Konto bei Queer Augsburg eingerichtet \
                 hattest.",
                "Hast du das nicht beim Vorstand beantragt? Dann antworte bitte auf diese E-Mail.",
            ),
            (
                AccountChange::TotpBlocked,
                false,
                "Codes deiner Authenticator-App für Queer Augsburg gesperrt",
                "am 13.11.2026 um 13:34 Uhr zum 10. Mal innerhalb von 24 Stunden ein falscher \
                 Code aus der Authenticator-App eingegeben. Deshalb wird bis zu 24 Stunden lang \
                 kein Code aus deiner Authenticator-App angenommen.",
                USE_THE_PASSKEY,
            ),
        ] {
            let mail = mail(change.clone(), first);
            assert_eq!(mail.to, "anna@example.org");
            assert_eq!(mail.subject, subject, "{change:?}");
            for part in [reading(&mail.text, false), reading(&mail.html, true)] {
                assert!(part.contains(line), "{change:?}: {part}");
                assert!(part.contains(advice), "{change:?}: {part}");
                assert_eq!(part.contains(FIRST), first, "{change:?}: {part}");
                assert!(!part.to_lowercase().contains("totp"), "{part}");
            }
            assert!(
                mail.html.contains(&format!("<title>{subject}</title>")),
                "{}",
                mail.html
            );
            assert!(placeholders(&mail.text).is_empty() && placeholders(&mail.html).is_empty());
        }
        // The board's mail names no kind of factor the member may never have had.
        let removed = mail(AccountChange::SecondFactorsRemoved, false);
        assert!(!removed.text.contains("Passkey") && !removed.text.contains("Authenticator"));
        // The figures of the block are the server's.
        assert_eq!(
            (TOTP_FAILURES_PER_WINDOW, TOTP_FAILURE_WINDOW_MS / HOUR_MS),
            (10, 24)
        );
        // An origin with what HTML must escape is escaped in the HTML part only.
        let odd = notice_mail(
            "a@b.de",
            "https://x.de/?a=1&b=<2>",
            &[notice(AccountChange::TotpRemoved, 0, false)],
        );
        assert!(odd.text.contains("https://x.de/?a=1&b=<2>/login"));
        assert!(odd
            .html
            .contains("https://x.de/?a=1&#38;b=&#60;2&#62;/login"));
        assert!(!odd.html.contains("<2>"));
    }

    /// The first passkey's mail says it was added as the second step and what a first
    /// factor's says, instead of how to delete it.
    #[test]
    fn the_first_passkeys_mail_says_that_every_login_needs_the_step_from_now_on() {
        let at = 1_794_573_240_000;
        let mail = |first| {
            passkey_mail(
                "a@b.de",
                "https://x.de",
                PasskeyChange::Added,
                "Handy",
                first,
                at,
            )
        };
        let (first, later) = (mail(true), mail(false));
        let added_as_step =
            "Uhr der Passkey „Handy“ als zweiter Schritt bei der Anmeldung hinzugefügt.";
        for part in [&first.text, &first.html] {
            assert!(part.contains(added_as_step), "{part}");
            assert!(part.contains(FIRST), "{part}");
            assert!(!part.contains("lösche den Passkey"), "{part}");
        }
        for part in [&later.text, &later.html] {
            assert!(
                part.contains("Uhr der Passkey „Handy“ hinzugefügt."),
                "{part}"
            );
            assert!(!part.contains(FIRST), "{part}");
            assert!(part.contains("lösche den Passkey"), "{part}");
        }
        assert_eq!(first.subject, later.subject);
    }

    /// Changes of the app among changes of passkeys are one mail of the account, each named;
    /// it says what a block's mail says when one is in it. With a first factor in it, it says
    /// that the account has the second step from now on and only the board removes it,
    /// instead of how to delete what the member does not know; without, how to delete
    /// passkeys and remove an app.
    #[test]
    fn a_change_of_the_app_among_passkey_changes_is_one_mail_that_names_each() {
        let notices = [
            notice(passkey(PasskeyChange::Removed, "<b>Alt</b>"), 0, false),
            notice(AccountChange::TotpAdded, 1, true),
            notice(passkey(PasskeyChange::Added, "Handy"), 2, false),
            notice(AccountChange::TotpBlocked, 3, false),
        ];
        let mail = notice_mail("anna@example.org", "https://queer-augsburg.de", &notices);
        assert_eq!(mail.subject, "Dein Konto bei Queer Augsburg wurde geändert");
        assert!(
            mail.text.contains(
                "- am 13.11.2026 um 13:34 Uhr: Passkey „<b>Alt</b>“ entfernt\n\
                 - am 13.11.2026 um 13:35 Uhr: Authenticator-App eingerichtet\n\
                 - am 13.11.2026 um 13:36 Uhr: Passkey „Handy“ hinzugefügt\n\
                 - am 13.11.2026 um 13:37 Uhr: Codes der Authenticator-App nach zu vielen \
                 falschen Codes gesperrt\n"
            ),
            "{}",
            mail.text
        );
        assert!(mail
            .html
            .contains("Passkey „&#60;b&#62;Alt&#60;/b&#62;“ entfernt"));
        assert!(!mail.html.contains("<b>Alt"));
        for part in [reading(&mail.text, false), reading(&mail.html, true)] {
            assert!(part.contains(LEAD) && part.contains(FIRST), "{part}");
            assert!(
                part.contains(
                    "Wegen zu vieler falscher Codes wird bis zu 24 Stunden lang kein Code aus \
                     deiner Authenticator-App angenommen."
                ),
                "{part}"
            );
            assert!(part.contains(USE_THE_PASSKEY), "{part}");
            assert!(!part.contains("lösche"), "{part}");
        }
        assert!(placeholders(&mail.text).is_empty() && placeholders(&mail.html).is_empty());

        // Without a first factor and without a block: what to do, naming both kinds.
        let plain = notice_mail(
            "anna@example.org",
            "https://queer-augsburg.de",
            &[
                notice(AccountChange::TotpRemoved, 0, false),
                notice(AccountChange::SecondFactorsRemoved, 1, false),
                notice(AccountChange::TotpAdded, 2, false),
            ],
        );
        assert!(
            plain.text.contains(
                "- am 13.11.2026 um 13:34 Uhr: Authenticator-App entfernt\n\
                 - am 13.11.2026 um 13:35 Uhr: zweiter Schritt bei der Anmeldung vom Vorstand \
                 entfernt\n\
                 - am 13.11.2026 um 13:36 Uhr: Authenticator-App eingerichtet\n"
            ),
            "{}",
            plain.text
        );
        for part in [reading(&plain.text, false), reading(&plain.html, true)] {
            assert!(
                !part.contains(FIRST) && !part.contains("Wegen zu vieler"),
                "{part}"
            );
            assert!(
                part.contains(
                    "lösche unter https://queer-augsburg.de/ich jeden Passkey, den du nicht \
                     kennst, entferne dort eine Authenticator-App, die du nicht eingerichtet \
                     hast, und wähle „Überall abmelden“."
                ),
                "{part}"
            );
        }
        // Passkeys alone keep their mail, which names the first factor too.
        let passkeys = notice_mail(
            "a@b.de",
            "https://x.de",
            &[
                notice(passkey(PasskeyChange::Added, "Handy"), 0, true),
                notice(passkey(PasskeyChange::Added, "Laptop"), 1, false),
            ],
        );
        assert_eq!(
            passkeys.subject,
            "Passkeys deines Kontos bei Queer Augsburg geändert"
        );
        for part in [
            reading(&passkeys.text, false),
            reading(&passkeys.html, true),
        ] {
            assert!(part.contains(LEAD) && part.contains(FIRST), "{part}");
            assert!(!part.contains("lösche"), "{part}");
        }
    }

    /// A first factor removed again in the same mail (its notice waited for a mail in
    /// flight, and the removal came along) gives the account no second step: the mail does
    /// not say it has one. It does while any factor added from the first one on stands.
    #[test]
    fn a_first_factor_removed_in_the_same_mail_is_not_called_the_accounts_second_step() {
        let says_first = |notices: &[AccountNotice]| {
            let mail = notice_mail("a@b.de", "https://x.de", notices);
            assert_eq!(mail.text.contains(FIRST), mail.html.contains(FIRST));
            mail.text.contains(FIRST)
        };
        for (undone, notices) in [
            (
                true,
                vec![
                    notice(passkey(PasskeyChange::Added, "Handy"), 0, true),
                    notice(passkey(PasskeyChange::Removed, "Handy"), 1, false),
                ],
            ),
            (
                true,
                vec![
                    notice(AccountChange::TotpAdded, 0, true),
                    notice(AccountChange::TotpRemoved, 1, false),
                ],
            ),
            (
                true,
                vec![
                    notice(passkey(PasskeyChange::Added, "Handy"), 0, true),
                    notice(AccountChange::SecondFactorsRemoved, 1, false),
                ],
            ),
            (
                false,
                vec![
                    notice(passkey(PasskeyChange::Added, "Handy"), 0, true),
                    notice(passkey(PasskeyChange::Removed, "Laptop"), 1, false),
                ],
            ),
            (
                false,
                vec![
                    notice(AccountChange::TotpRemoved, 0, false),
                    notice(AccountChange::TotpAdded, 1, true),
                ],
            ),
            // A factor added beside the first one in the same mail still stands.
            (
                false,
                vec![
                    notice(passkey(PasskeyChange::Added, "Handy"), 0, true),
                    notice(passkey(PasskeyChange::Added, "Laptop"), 1, false),
                    notice(passkey(PasskeyChange::Removed, "Handy"), 2, false),
                ],
            ),
            (
                false,
                vec![
                    notice(AccountChange::TotpAdded, 0, true),
                    notice(passkey(PasskeyChange::Added, "Handy"), 1, false),
                    notice(AccountChange::TotpRemoved, 2, false),
                ],
            ),
            // Everything added from the first one on removed again, one by one or by the
            // board.
            (
                true,
                vec![
                    notice(AccountChange::TotpAdded, 0, true),
                    notice(passkey(PasskeyChange::Added, "Handy"), 1, false),
                    notice(AccountChange::TotpRemoved, 2, false),
                    notice(passkey(PasskeyChange::Removed, "Handy"), 3, false),
                ],
            ),
            (
                true,
                vec![
                    notice(AccountChange::TotpAdded, 0, true),
                    notice(passkey(PasskeyChange::Added, "Handy"), 1, false),
                    notice(AccountChange::SecondFactorsRemoved, 2, false),
                ],
            ),
        ] {
            assert_eq!(says_first(&notices), !undone, "{notices:?}");
        }
    }

    /// The old address of a change that also removed the second factors gets one mail that
    /// says both, worded as the change's own mail.
    #[test]
    fn the_old_address_is_told_that_the_second_factors_went_with_the_change() {
        let changed = notice(AccountChange::LoginEmailChanged, 0, false);
        let removed = notice(AccountChange::SecondFactorsRemoved, 0, false);
        let both = notice_mail(
            "alt@example.org",
            "https://queer-augsburg.de",
            &[removed, changed.clone()],
        );
        assert_eq!(
            both,
            login_email_changed_mail(
                "alt@example.org",
                "https://queer-augsburg.de",
                true,
                1_794_573_240_000
            )
        );
        let sentence = "Dabei hat der Vorstand auch den zweiten Schritt bei der Anmeldung \
                        entfernt, den du für dieses Konto eingerichtet hattest.";
        assert!(both.text.contains(sentence) && both.html.contains(sentence));
        let alone = notice_mail("alt@example.org", "https://queer-augsburg.de", &[changed]);
        assert!(!alone.text.contains(sentence) && !alone.html.contains(sentence));
    }

    /// Both parts of every mail say the same: the HTML part as it reads is the text part.
    #[test]
    fn the_html_part_of_every_mail_reads_as_its_text_part() {
        let at = 1_794_573_240_000;
        let origin = "https://queer-augsburg.de";
        let mut mails = vec![magic_link_mail("a@b.de", &verify_page(origin), "T0k3n")];
        let kinds = [
            passkey(PasskeyChange::Added, "Handy"),
            passkey(PasskeyChange::Removed, "Handy"),
            AccountChange::LoginEmailChanged,
            AccountChange::TotpAdded,
            AccountChange::TotpRemoved,
            AccountChange::SecondFactorsRemoved,
            AccountChange::TotpBlocked,
        ];
        for change in &kinds {
            for first in [false, true] {
                mails.push(notice_mail(
                    "a@b.de",
                    origin,
                    &[notice(change.clone(), 0, first)],
                ));
            }
        }
        for first in [false, true] {
            let all: Vec<AccountNotice> = kinds
                .iter()
                .enumerate()
                .map(|(minute, change)| notice(change.clone(), minute as i64, first))
                .collect();
            mails.push(notice_mail("a@b.de", origin, &all));
            mails.push(notice_mail("a@b.de", origin, &all[..2]));
        }
        mails.push(login_email_changed_mail("a@b.de", origin, true, at));
        assert_eq!(mails.len(), 20);
        for mail in mails {
            assert_eq!(
                reading(&mail.html, true),
                reading(&mail.text, false),
                "{}",
                mail.subject
            );
        }
    }

    #[test]
    fn summer_time_is_shown_too() {
        // 2026-07-01 10:00 UTC is 12:00 in Berlin.
        let mail = passkey_mail(
            "a@b.de",
            "https://x.de",
            PasskeyChange::Added,
            "n",
            false,
            1_782_900_000_000,
        );
        assert!(
            mail.text.contains("am 01.07.2026 um 12:00 Uhr"),
            "{}",
            mail.text
        );
    }

    /// The mailer has the mail once `send_in_background` returns, before its task ran (this
    /// runtime has one thread and the test does not yield).
    #[tokio::test(flavor = "current_thread")]
    async fn a_mail_sent_in_the_background_is_handed_over_at_once() {
        let mailer = RecordingMailer::default();
        send_in_background(
            &mailer,
            magic_link_mail("a@b.de", &verify_page("https://x.de"), "t"),
            "test",
        );
        let mails = mailer.mails();
        assert_eq!(mails.len(), 1);
        assert_eq!(mails[0].to, "a@b.de");
    }

    #[test]
    fn send_failures_are_described_without_their_text() {
        let error = anyhow::Error::from("no address".parse::<lettre::Address>().unwrap_err());
        assert_eq!(failure_kind(&error), "address");
        let error = anyhow::Error::from(MailTimedOut(std::time::Duration::from_secs(30)));
        assert_eq!(failure_kind(&error), "timeout");
        assert_eq!(
            failure_kind(&anyhow::anyhow!("550 <anna@example.org>")),
            "other"
        );
    }
}
