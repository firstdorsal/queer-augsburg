//! The mails of the login: the link, and a notice when a passkey is added or removed or the
//! login email is changed. Sent after the answer, in the background, so neither the answer's
//! status nor its timing tells whether a mail went out.

use super::MAGIC_LINK_LIFETIME_MS;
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
});
mail_parts!(PasskeysChangedText = "passkeys_changed.txt", PasskeysChangedHtml = "passkeys_changed.html" {
    changes: Vec<ChangeLine>,
    ui_origin: String,
});
mail_parts!(AccountChangedText = "account_changed.txt", AccountChangedHtml = "account_changed.html" {
    changes: Vec<ChangeLine>,
    ui_origin: String,
});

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
        }
    }
}

/// One change of an account that a notice mail tells about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountNotice {
    pub change: AccountChange,
    pub at_ms: i64,
}

/// The notice mail for the changes since the last one to its recipient (at most one such mail
/// every [`NOTICE_INTERVAL_MS`](super::NOTICE_INTERVAL_MS)): one change is its own mail,
/// several are listed in one, oldest first.
pub fn notice_mail(to: &str, ui_origin: &str, notices: &[AccountNotice]) -> Mail {
    if let [notice] = notices {
        return match &notice.change {
            AccountChange::Passkey { change, name } => {
                passkey_mail(to, ui_origin, *change, name, notice.at_ms)
            }
            AccountChange::LoginEmailChanged => {
                login_email_changed_mail(to, ui_origin, notice.at_ms)
            }
        };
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
            };
            ChangeLine { date, time, what }
        })
        .collect();
    let ui_origin = ui_origin.to_string();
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
            },
            PasskeysChangedHtml { changes, ui_origin },
        )
    } else {
        mail(
            to,
            ACCOUNT_CHANGED_SUBJECT,
            AccountChangedText {
                changes: changes.clone(),
                ui_origin: ui_origin.clone(),
            },
            AccountChangedHtml { changes, ui_origin },
        )
    }
}

/// The notice to the old login email that the owner gave the account another one.
pub fn login_email_changed_mail(to: &str, ui_origin: &str, at_ms: i64) -> Mail {
    let (date, time) = berlin(at_ms);
    mail(
        to,
        LOGIN_EMAIL_CHANGED_SUBJECT,
        LoginEmailChangedText {
            date: date.clone(),
            time: time.clone(),
            ui_origin: ui_origin.to_string(),
        },
        LoginEmailChangedHtml {
            date,
            time,
            ui_origin: ui_origin.to_string(),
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

/// The notice of one change to a passkey. `at_ms` is shown in Europe/Berlin.
pub fn passkey_mail(
    to: &str,
    ui_origin: &str,
    change: PasskeyChange,
    name: &str,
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
            },
            PasskeyAddedHtml {
                date,
                time,
                name,
                ui_origin,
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
        let removed = passkey_mail("a@b.de", "https://x.de", PasskeyChange::Removed, "n", at);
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
        };
        let one = [notice(PasskeyChange::Added, "Laptop", 0)];
        assert_eq!(
            notice_mail("a@b.de", "https://x.de", &one),
            passkey_mail("a@b.de", "https://x.de", PasskeyChange::Added, "Laptop", at)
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
        };
        let mail = notice_mail(
            "alt@example.org",
            "https://queer-augsburg.de",
            std::slice::from_ref(&changed),
        );
        assert_eq!(
            mail,
            login_email_changed_mail("alt@example.org", "https://queer-augsburg.de", at)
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

    #[test]
    fn summer_time_is_shown_too() {
        // 2026-07-01 10:00 UTC is 12:00 in Berlin.
        let mail = passkey_mail(
            "a@b.de",
            "https://x.de",
            PasskeyChange::Added,
            "n",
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
