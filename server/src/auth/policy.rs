//! The rules of the login that the website states or follows: the lifetimes and the IPv6
//! prefixes of the privacy notice, the passkey limits, the limits on wrong second factors, the
//! codes of the Authenticator-App, the waits of the login page. The website imports them as
//! `web/src/apiTypes/authPolicy.json`, of the type `AuthPolicy.ts` (ts-rs), so it never copies
//! a number of the server. The rate limits' numbers are not here: they are `auth.limits` in the
//! config, the same for every website build.

use super::client_ip::{IPV6_CLIENT_PREFIX_BITS, IPV6_SITE_PREFIX_BITS};
use super::cookie::SECURE_SESSION_COOKIE;
use super::rate_limit::MEMBER_MAIL_PERIOD;
use super::totp::{DIGITS, STEP_SECONDS};
use super::{
    CEREMONY_LIFETIME_MS, ENDED_SESSION_RETENTION_MS, HOUSEKEEPING_INTERVAL,
    MAGIC_LINKS_PER_ADDRESS_HOUR, MAGIC_LINKS_PER_HOUR, MAGIC_LINK_COOLDOWN_MS,
    MAGIC_LINK_LIFETIME_MS, MAGIC_LINK_RETENTION_MS, MAX_PASSKEYS, MAX_PASSKEY_NAME_CHARS,
    NOTICE_GIVE_UP_MS, NOTICE_INTERVAL_MS, NOTICE_RETENTION_MS, PURGE_INTERVAL, RECENT_LOGIN_MS,
    SECOND_FACTOR_FAILURES_PER_LINK, SESSION_ABSOLUTE_MS, SESSION_IDLE_MS,
    TOTP_FAILURES_PER_WINDOW, TOTP_FAILURE_WINDOW_MS, TOTP_PENDING_MS,
};
use serde::Serialize;
use std::time::Duration;
use ts_rs::TS;

/// Where the website reads the policy, from the server's directory.
pub const WEB_COPY: &str = "../web/src/apiTypes/authPolicy.json";

/// Durations in milliseconds, counts as numbers.
#[derive(TS, Serialize, Debug, Clone, PartialEq, Eq)]
#[ts(export, export_to = "../web/src/apiTypes/")]
pub struct AuthPolicy {
    /// How long a mailed link can be used.
    #[ts(type = "number")]
    pub magic_link_lifetime_ms: i64,
    /// One mailed link per address and requesting client in this time.
    #[ts(type = "number")]
    pub magic_link_cooldown_ms: i64,
    /// Mailed links per address and requesting client in an hour.
    #[ts(type = "number")]
    pub magic_links_per_hour: i64,
    /// Mailed links per address in an hour, over all clients.
    #[ts(type = "number")]
    pub magic_links_per_address_hour: i64,
    /// How long the row of a mailed link stays.
    #[ts(type = "number")]
    pub magic_link_retention_ms: i64,
    /// A session ends this long after its last request…
    #[ts(type = "number")]
    pub session_idle_ms: i64,
    /// …and this long after its login in any case.
    #[ts(type = "number")]
    pub session_absolute_ms: i64,
    /// How long an ended session's row stays.
    #[ts(type = "number")]
    pub ended_session_retention_ms: i64,
    /// Adding or removing a second factor (a passkey, the Authenticator-App) needs a full
    /// login at most this old: the mailed link, and the second factor if the account has one.
    /// After it a page asks for a new login before such a change.
    #[ts(type = "number")]
    pub recent_login_ms: i64,
    /// Wrong second factors given with one link (a refused passkey answer, a wrong code)
    /// after which the link logs nobody in any more.
    #[ts(type = "number")]
    pub second_factor_failures_per_link: i64,
    /// The wrong code of an account's Authenticator-App, counted over all its links, that
    /// blocks its codes…
    #[ts(type = "number")]
    pub totp_failures_per_window: i64,
    /// …for the rest of this time, which begins with the first wrong code. Only its end ends
    /// the count, a right code does not.
    #[ts(type = "number")]
    pub totp_failure_window_ms: i64,
    /// The digits of a code of the Authenticator-App.
    #[ts(type = "number")]
    pub totp_digits: i64,
    /// How long a code of the Authenticator-App is the current one (its period).
    #[ts(type = "number")]
    pub totp_period_ms: i64,
    /// A setup of the Authenticator-App is confirmed by a code within this time of its start,
    /// and its secret is removed after it.
    #[ts(type = "number")]
    pub totp_pending_ms: i64,
    /// How long a passkey ceremony (its challenge) lives.
    #[ts(type = "number")]
    pub ceremony_lifetime_ms: i64,
    #[ts(type = "number")]
    pub max_passkeys: i64,
    /// In characters (Unicode scalar values), after trimming.
    #[ts(type = "number")]
    pub max_passkey_name_chars: i64,
    /// At most one notice mail per account and recipient in this time, except the notices of
    /// the account's first second factor and of the block of its codes, which do not wait.
    #[ts(type = "number")]
    pub notice_interval_ms: i64,
    /// How long a mailed notice's row stays.
    #[ts(type = "number")]
    pub notice_retention_ms: i64,
    /// A change whose notice mail did not go out within this time is given up.
    #[ts(type = "number")]
    pub notice_give_up_ms: i64,
    /// How often expired ceremonies are removed, waiting notices go out and the rate limits
    /// forget clients with a full allowance.
    #[ts(type = "number")]
    pub housekeeping_interval_ms: i64,
    /// How often ended sessions, old links and old notices are removed.
    #[ts(type = "number")]
    pub purge_interval_ms: i64,
    /// The period the mails confirming saved member data are counted in, per client and per
    /// account.
    #[ts(type = "number")]
    pub member_mail_period_ms: i64,
    /// The bits of an IPv6 address the rate limits keep of a client.
    #[ts(type = "number")]
    pub ipv6_client_prefix_bits: i64,
    /// The bits of an IPv6 address a link's requester and the per-site limit keep.
    #[ts(type = "number")]
    pub ipv6_site_prefix_bits: i64,
    /// The session cookie's name on the website (HTTPS).
    pub session_cookie: String,
}

fn millis(duration: Duration) -> i64 {
    i64::try_from(duration.as_millis()).expect("an interval of the login fits in i64")
}

impl AuthPolicy {
    /// The server's values.
    pub fn current() -> Self {
        Self {
            magic_link_lifetime_ms: MAGIC_LINK_LIFETIME_MS,
            magic_link_cooldown_ms: MAGIC_LINK_COOLDOWN_MS,
            magic_links_per_hour: MAGIC_LINKS_PER_HOUR,
            magic_links_per_address_hour: MAGIC_LINKS_PER_ADDRESS_HOUR,
            magic_link_retention_ms: MAGIC_LINK_RETENTION_MS,
            session_idle_ms: SESSION_IDLE_MS,
            session_absolute_ms: SESSION_ABSOLUTE_MS,
            ended_session_retention_ms: ENDED_SESSION_RETENTION_MS,
            recent_login_ms: RECENT_LOGIN_MS,
            second_factor_failures_per_link: i64::from(SECOND_FACTOR_FAILURES_PER_LINK),
            totp_failures_per_window: i64::from(TOTP_FAILURES_PER_WINDOW),
            totp_failure_window_ms: TOTP_FAILURE_WINDOW_MS,
            totp_digits: i64::from(DIGITS),
            totp_period_ms: i64::try_from(STEP_SECONDS * 1000).expect("30 s fits in i64"),
            totp_pending_ms: TOTP_PENDING_MS,
            ceremony_lifetime_ms: CEREMONY_LIFETIME_MS,
            max_passkeys: MAX_PASSKEYS,
            max_passkey_name_chars: i64::try_from(MAX_PASSKEY_NAME_CHARS).expect("64 fits in i64"),
            notice_interval_ms: NOTICE_INTERVAL_MS,
            notice_retention_ms: NOTICE_RETENTION_MS,
            notice_give_up_ms: NOTICE_GIVE_UP_MS,
            housekeeping_interval_ms: millis(HOUSEKEEPING_INTERVAL),
            purge_interval_ms: millis(PURGE_INTERVAL),
            member_mail_period_ms: millis(MEMBER_MAIL_PERIOD),
            ipv6_client_prefix_bits: i64::from(IPV6_CLIENT_PREFIX_BITS),
            ipv6_site_prefix_bits: i64::from(IPV6_SITE_PREFIX_BITS),
            session_cookie: SECURE_SESSION_COOKIE.to_string(),
        }
    }

    /// The file the website imports: JSON indented as the website's formatter writes it.
    pub fn web_copy(&self) -> String {
        let mut out = Vec::new();
        let formatter = serde_json::ser::PrettyFormatter::with_indent(b"    ");
        let mut serializer = serde_json::Serializer::with_formatter(&mut out, formatter);
        self.serialize(&mut serializer)
            .expect("the policy is plain JSON");
        let mut text = String::from_utf8(out).expect("serde_json writes UTF-8");
        text.push('\n');
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    /// The website's copy is the server's policy. A stale copy fails here and is rewritten, so
    /// a local run leaves the current file to commit; CI, which runs on the committed file,
    /// fails until it is.
    #[test]
    fn the_websites_copy_is_the_servers_policy() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(WEB_COPY);
        let current = AuthPolicy::current().web_copy();
        let written = std::fs::read_to_string(&path).ok();
        if written.as_deref() != Some(current.as_str()) {
            std::fs::write(&path, &current).unwrap();
            panic!(
                "{} did not hold the server's policy; it is rewritten now, commit it",
                path.display()
            );
        }
    }

    #[test]
    fn the_policy_is_the_servers_constants() {
        let policy = AuthPolicy::current();
        assert_eq!(policy.magic_link_lifetime_ms, 10 * 60_000);
        assert_eq!(policy.magic_link_cooldown_ms, 60_000);
        assert_eq!(policy.recent_login_ms, 15 * 60_000);
        assert_eq!(policy.second_factor_failures_per_link, 5);
        assert_eq!(policy.totp_failures_per_window, 10);
        assert_eq!(policy.totp_failure_window_ms, 24 * 3_600_000);
        assert_eq!(policy.totp_digits, 6);
        assert_eq!(policy.totp_period_ms, 30_000);
        assert_eq!(policy.totp_pending_ms, 15 * 60_000);
        assert_eq!(policy.max_passkey_name_chars, 64);
        assert_eq!(policy.housekeeping_interval_ms, 60_000);
        assert_eq!(policy.purge_interval_ms, 3_600_000);
        assert_eq!(policy.member_mail_period_ms, 3_600_000);
        assert_eq!(
            (policy.ipv6_site_prefix_bits, policy.ipv6_client_prefix_bits),
            (48, 64)
        );
        assert_eq!(policy.session_cookie, "__Host-qa_session");
        let json: serde_json::Value = serde_json::from_str(&policy.web_copy()).unwrap();
        assert_eq!(json["magic_link_lifetime_ms"], 600_000);
        assert_eq!(json["session_cookie"], "__Host-qa_session");
    }
}
