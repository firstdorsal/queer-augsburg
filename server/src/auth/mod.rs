//! The own login: a link mailed to the login email, or a passkey, makes a session in Postgres,
//! which the cookie `__Host-qa_session` names (`cookie.rs`).
//!
//! The handlers are in `methods/auth_*.rs`, their shared parts in `http.rs`, every query in
//! `store.rs`. Nothing here logs an address, a token or a cookie: ids and counts only.

pub mod client_ip;
pub mod cookie;
pub mod email;
pub mod error;
pub mod housekeeping;
pub mod http;
pub mod ids;
pub mod login_email_change;
pub mod mail;
pub mod notices;
pub mod origin_guard;
pub mod policy;
pub mod rate_limit;
pub mod redirect;
pub mod store;
pub mod tokens;
pub mod totp;
pub mod webauthn;

use crate::config::{RateLimitConfig, ServerConfig, WebOrigin};
use crate::db::DB;
use crate::types::SessionMethod;
use client_ip::ClientKey;
use ipnet::IpNet;
use mail::Mailer;
use rate_limit::{LimitClock, MailTo, RateLimits};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::broadcast;
use url::Url;

/// The site's name as a member's devices show it: in the passkey dialog (the name of the
/// WebAuthn relying party) and in the code app (the issuer of the `otpauth` URL). It must
/// contain no colon: the label of that URL splits issuer and account at one, and `totp`
/// makes no URL with such an issuer.
pub const SITE_NAME: &str = "Queer Augsburg";

/// The time units of the login's millisecond timestamps.
pub(crate) const MINUTE_MS: i64 = 60_000;
pub(crate) const HOUR_MS: i64 = 60 * MINUTE_MS;
pub(crate) const DAY_MS: i64 = 24 * HOUR_MS;

/// A session ends 30 days after its last request…
pub const SESSION_IDLE_MS: i64 = 30 * DAY_MS;
/// …and 90 days after the login in any case.
pub const SESSION_ABSOLUTE_MS: i64 = 90 * DAY_MS;
/// The idle expiry is moved on at most this often per session (SQL `slide_session`): the
/// requests in between read the session without writing it.
pub const SESSION_TOUCH_INTERVAL_MS: i64 = MINUTE_MS;
pub const MAGIC_LINK_LIFETIME_MS: i64 = 10 * MINUTE_MS;
/// One mailed link per address and requesting client in this time…
pub const MAGIC_LINK_COOLDOWN_MS: i64 = MINUTE_MS;
/// …and at most this many per hour. Per client, so a stranger who knows a member's address
/// cannot use up the member's own allowance.
pub const MAGIC_LINKS_PER_HOUR: i64 = 5;
/// Per address over all clients, against mail bombing one mailbox from many clients.
pub const MAGIC_LINKS_PER_ADDRESS_HOUR: i64 = 20;
/// A step that outlives every session (adding a passkey) needs a login at most this old
/// ([`require_recent_login`]): a stolen cookie or an unlocked shared device must not turn into
/// a passkey that outlives "überall abmelden".
pub const RECENT_LOGIN_MS: i64 = 15 * MINUTE_MS;
/// Longer than the browser's own timeout (webauthn-rs asks for 300 s).
pub const CEREMONY_LIFETIME_MS: i64 = 6 * MINUTE_MS;
/// An email-first passkey login start, and a passkey login finish that is refused, answer no
/// earlier than this after the request reached its handler (`http::AnswerFloor`). What the
/// server does for an address depends on what the address has (an account's passkeys are read,
/// go into the ceremony and are checked at the finish; a decoy has none), and without the wait
/// that work would show in how long the answer takes. Far above that work, which takes a few
/// milliseconds with a commit to disk; an answer that takes longer than this (a stalled
/// database) is not held back and is not made alike. The wait hides the time of the work, not
/// every trace of it in the process: on glibc, which the tests run on, the allocator tidies the
/// memory the work freed with the next large allocation, so the request that follows at once
/// takes some microseconds longer after more work. The server's image is built with musl,
/// whose allocator shows no such difference.
pub const EMAIL_FIRST_ANSWER_TIME: Duration = Duration::from_millis(50);
pub const MAX_PASSKEYS: i64 = 20;
pub const MAX_PASSKEY_NAME_CHARS: usize = 64;
/// How often ended sessions, old links and old account notices are removed.
pub const PURGE_INTERVAL: Duration = Duration::from_secs(3600);
/// How often expired ceremonies are removed, account notices that waited go out and the rate
/// limits forget clients with a full allowance (`housekeeping`). Ceremonies of a minute past
/// their lifetime at most, not of an hour; the notice mails go out in tasks of their own, so a
/// slow mail server never holds up the removal.
pub const HOUSEKEEPING_INTERVAL: Duration = Duration::from_secs(60);
/// At most one notice mail per account and recipient in this time; changes in between wait
/// and go out together (anyone can make an account, and the notices would be bounded by
/// nothing but the passkey steps of whoever changes them).
pub const NOTICE_INTERVAL_MS: i64 = 10 * MINUTE_MS;
/// After a failed notice mail, the account's notices wait as long as the oldest of them has
/// waited, at least this long (a mail that always fails is not tried every minute, forever)
/// …
pub const NOTICE_RETRY_MIN_MS: i64 = MINUTE_MS;
/// … and at most this long: about 150 tries in a day.
pub const NOTICE_RETRY_MAX_MS: i64 = NOTICE_INTERVAL_MS;
/// A change whose notice mail did not go out within this time of the change is given up: its
/// row is deleted at the next failure, so it does not stay for good.
pub const NOTICE_GIVE_UP_MS: i64 = DAY_MS;
/// The changes a notice mail names are claimed for it while it is sent
/// (`account_notices.claimed_at`): nobody else takes the account's notices meanwhile. A claim
/// this old was never finished (the server stopped while sending) and its changes are taken
/// again: a notice goes out at least once, rather than at most once.
pub const NOTICE_CLAIM_MS: i64 = 5 * MINUTE_MS;
// A claim outlives the longest send the mail transport allows, and is over before the
// account's next interval.
const _: () = assert!(NOTICE_CLAIM_MS > (crate::config::MAX_MAIL_TIMEOUT_SECONDS * 1000) as i64);
const _: () = assert!(NOTICE_CLAIM_MS < NOTICE_INTERVAL_MS);
// A retry waits at least one housekeeping run, and never longer than the interval does.
const _: () = assert!(NOTICE_RETRY_MIN_MS >= HOUSEKEEPING_INTERVAL.as_millis() as i64);
const _: () = assert!(NOTICE_RETRY_MIN_MS <= NOTICE_RETRY_MAX_MS);
const _: () = assert!(NOTICE_RETRY_MAX_MS <= NOTICE_INTERVAL_MS);
/// A mailed account notice stays this long (the interval counts the last one).
pub const NOTICE_RETENTION_MS: i64 = DAY_MS;
/// Ended sessions stay this long after their end, for questions about a login.
pub const ENDED_SESSION_RETENTION_MS: i64 = 7 * DAY_MS;
/// Mailed links stay a day: the cooldown and the hourly cap count them.
pub const MAGIC_LINK_RETENTION_MS: i64 = DAY_MS;
/// How often an open editor socket checks its session and capability in the database
/// (`document_sync::may_stay`). Sessions expire and capabilities change by hand in the
/// database, neither of which can push: the one deliberate poll. Logouts in this server are
/// pushed (`Revocation`).
pub const EDITOR_CHECK_INTERVAL: Duration = Duration::from_secs(30);
/// The name of the key of the decoy credential ids in `auth_keys`.
pub const DECOY_KEY_NAME: &str = "email_first_decoy";

/// Who a request is from, as the handlers see it: a live session and its user, or nobody.
/// `AuthExtractor` and the extractors of `http.rs` fill it from the cookie.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Auth(Option<SessionUser>);

/// The user of a live session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionUser {
    pub user_id: String,
    pub session: SessionRef,
}

impl Auth {
    /// Nobody logged in.
    pub fn anonymous() -> Self {
        Self(None)
    }

    pub fn logged_in(user: SessionUser) -> Self {
        Self(Some(user))
    }

    pub fn user(&self) -> Option<&SessionUser> {
        self.0.as_ref()
    }

    pub fn into_user(self) -> Option<SessionUser> {
        self.0
    }

    pub fn user_id(&self) -> Option<&str> {
        self.0.as_ref().map(|user| user.user_id.as_str())
    }

    pub fn session(&self) -> Option<SessionRef> {
        self.0.as_ref().map(|user| user.session)
    }
}

/// A live session (row of `sessions`), as the request's cookie found it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SessionRef {
    pub id: i64,
    /// When its login happened.
    pub created_at: i64,
    pub method: SessionMethod,
    /// When it ends unless used again, as of this request (after its slide).
    pub expires_at: i64,
}

impl SessionRef {
    /// How long the session's login still counts as recent at `at` ([`RECENT_LOGIN_MS`]); 0
    /// once it does not.
    pub fn recent_login_left_ms(&self, at: i64) -> i64 {
        (self.created_at + RECENT_LOGIN_MS - at).max(0)
    }
}

/// `Ok` if the login of `session` was at most [`RECENT_LOGIN_MS`] before `at`, else 403
/// `reauth_required`: for a step that outlives every session, a fresh login, not any cookie.
pub fn require_recent_login(session: &SessionRef, at: i64) -> Result<(), error::AuthError> {
    if at - session.created_at <= RECENT_LOGIN_MS {
        Ok(())
    } else {
        Err(crate::types::AuthErrorCode::ReauthRequired.into())
    }
}

/// Ends open editor sockets at once (`methods/document_sync.rs`): a logout happens in this
/// process, so it is pushed instead of waiting for the sockets' next check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Revocation {
    Session(i64),
    User(String),
}

/// The name of the passkey as stored: trimmed, 1 to [`MAX_PASSKEY_NAME_CHARS`] characters, no
/// control characters.
pub fn passkey_name(raw: &str) -> Option<String> {
    let name = raw.trim();
    let length = name.chars().count();
    ((1..=MAX_PASSKEY_NAME_CHARS).contains(&length) && !name.chars().any(char::is_control))
        .then(|| name.to_string())
}

/// What the login needs from the config, checked by `config::parse_config`.
#[derive(Debug, Clone)]
pub struct AuthSettings {
    /// The website (`uiOrigin`): the relying party, the links, the cookie's `Secure`.
    pub ui_origin: Url,
    /// `services[].allowedOrigins`: with `uiOrigin`, the origins of the origin guard, CORS and
    /// the editor's WebSocket.
    pub allowed_origins: Vec<WebOrigin>,
    /// `auth.trustedProxies`: peers whose `X-Forwarded-For` is believed.
    pub trusted_proxies: Vec<IpNet>,
    /// `dev.enabled`: routes `POST /api/auth/dev_login/` and the API reference `/docs`.
    pub dev_enabled: bool,
    /// `auth.interosseaLegacyRoutes`: the endpoints stale web bundles of the Interossea login
    /// still call.
    pub legacy_routes: bool,
    /// `auth.limits`.
    pub limits: RateLimitConfig,
}

impl AuthSettings {
    pub fn from_config(config: &ServerConfig) -> Self {
        Self {
            ui_origin: config.ui_origin.clone(),
            allowed_origins: config
                .services
                .iter()
                .flat_map(|service| service.allowed_origins.iter().cloned())
                .collect(),
            trusted_proxies: config.auth.trusted_proxies.clone(),
            dev_enabled: config.dev.enabled,
            legacy_routes: config.auth.interossea_legacy_routes,
            limits: config.auth.limits,
        }
    }
}

/// The line `main` logs at the start while `auth.interosseaLegacyRoutes` is on: the operator
/// checks it after a deployment, since without the routes cached old bundles renew without
/// pause.
pub const LEGACY_ROUTES_LOG_LINE: &str =
    "auth: Interossea legacy routes ON (auth.interosseaLegacyRoutes), until the cleanup release";

/// The line `main` logs at the start about `auth.trustedProxies`: the operator checks it after
/// a deployment, since a missing or wrong proxy makes every request count as the proxy's.
pub fn trusted_proxies_log_line(trusted_proxies: &[IpNet]) -> String {
    if trusted_proxies.is_empty() {
        "auth: trusted proxies: none (X-Forwarded-For is never read)".to_string()
    } else {
        let list: Vec<String> = trusted_proxies.iter().map(IpNet::to_string).collect();
        format!(
            "auth: trusted proxies: {} (X-Forwarded-For is read from these peers only)",
            list.join(", ")
        )
    }
}

/// Everything the login needs at run time, built once by `main` ([`AuthContext::builder`] and
/// [`AuthContextBuilder::load`]) and by each test. Its fields are private: the keys and the
/// origins are set once, from the database and the config, and read through methods only.
///
/// **One server process.** Several things of the login live in this process and nowhere else:
/// the rate limits and the server's mail budget (`rate_limit.rs`), the key of
/// `magic_link_tokens.requester` (random per start), the revocations pushed to open editor
/// sockets ([`Revocation`]). A second instance behind the same
/// proxy would give every client a second allowance and a second mail budget, would not see the
/// other's per-client link limit (its requester key differs), and would not close editor
/// sockets of a logout the other answered (until their next session check). Running more than
/// one needs these moved into the database (or another shared store) first.
pub struct AuthContext {
    webauthn: ::webauthn_rs::Webauthn,
    limits: RateLimits,
    decoy_key: [u8; 32],
    mailer: Arc<dyn Mailer>,
    ui_origin: Url,
    /// `uiOrigin` as an `Origin` header spells it (no trailing slash).
    ui_web_origin: WebOrigin,
    /// The website's page that uses a mailed link (`mail::VERIFY_PATH`).
    verify_page: Url,
    /// `uiOrigin` and the allowed origins, each once.
    origins: Vec<WebOrigin>,
    /// `Secure` on the cookie: everything but plain HTTP on this machine.
    secure_cookie: bool,
    trusted_proxies: Vec<IpNet>,
    dev_enabled: bool,
    legacy_routes: bool,
    revocations: broadcast::Sender<Revocation>,
    /// The key of `magic_link_tokens.requester`, random per process: the table never holds
    /// anything that maps back to a client's address once the process is gone. A restart
    /// gives every client a fresh per-client allowance; the per-address cap still holds.
    requester_key: [u8; 32],
    editor_check_interval: Duration,
}

/// How an [`AuthContext`] is made. In production: [`AuthContext::builder`], then
/// [`Self::load`]. The test-only settings exist with the `test-support` feature only.
pub struct AuthContextBuilder {
    settings: AuthSettings,
    mailer: Arc<dyn Mailer>,
    limit_clock: LimitClock,
    editor_check_interval: Duration,
}

impl AuthContextBuilder {
    /// The context with the decoy key from the database (made there at the first start).
    pub async fn load(self, db: &DB) -> anyhow::Result<AuthContext> {
        let decoy_key = db.auth_key(DECOY_KEY_NAME).await?;
        self.build_with_key(decoy_key)
    }

    fn build_with_key(self, decoy_key: [u8; 32]) -> anyhow::Result<AuthContext> {
        let Self {
            settings,
            mailer,
            limit_clock,
            editor_check_interval,
        } = self;
        let (revocations, _) = broadcast::channel(REVOCATION_CHANNEL_CAPACITY);
        let mut requester_key = [0u8; 32];
        rand::RngCore::fill_bytes(&mut rand::thread_rng(), &mut requester_key);
        let ui_web_origin = WebOrigin::of(&settings.ui_origin);
        let mut origins = vec![ui_web_origin.clone()];
        for origin in settings.allowed_origins {
            if !origins.contains(&origin) {
                origins.push(origin);
            }
        }
        Ok(AuthContext {
            webauthn: webauthn::relying_party(&settings.ui_origin)?,
            verify_page: settings.ui_origin.join(mail::VERIFY_PATH)?,
            limits: RateLimits::with_clock(&settings.limits, limit_clock),
            decoy_key,
            mailer,
            secure_cookie: settings.ui_origin.scheme() == "https",
            ui_origin: settings.ui_origin,
            ui_web_origin,
            origins,
            trusted_proxies: settings.trusted_proxies,
            dev_enabled: settings.dev_enabled,
            legacy_routes: settings.legacy_routes,
            revocations,
            requester_key,
            editor_check_interval,
        })
    }
}

#[cfg(any(test, feature = "test-support"))]
impl AuthContextBuilder {
    /// The context with `decoy_key`, without a database.
    pub fn build(self, decoy_key: [u8; 32]) -> anyhow::Result<AuthContext> {
        self.build_with_key(decoy_key)
    }

    /// The mails go to `mailer` instead.
    pub fn mailer(mut self, mailer: Arc<dyn Mailer>) -> Self {
        self.mailer = mailer;
        self
    }

    /// The rate limits on a clock that moves only when the test moves it.
    pub fn stopped_limits(mut self, clock: rate_limit::StoppedClock) -> Self {
        self.limit_clock = LimitClock::Stopped(clock);
        self
    }

    /// Instead of [`EDITOR_CHECK_INTERVAL`], for a test that waits for the poll.
    pub fn editor_check_interval(mut self, interval: Duration) -> Self {
        self.editor_check_interval = interval;
        self
    }
}

/// Logouts in flight to the editor sockets before a slow socket misses some; one that does
/// asks the database instead (`document_sync`).
pub const REVOCATION_CHANNEL_CAPACITY: usize = 64;

impl AuthContext {
    pub fn builder(settings: AuthSettings, mailer: Arc<dyn Mailer>) -> AuthContextBuilder {
        AuthContextBuilder {
            settings,
            mailer,
            limit_clock: LimitClock::real(),
            editor_check_interval: EDITOR_CHECK_INTERVAL,
        }
    }

    pub fn webauthn(&self) -> &::webauthn_rs::Webauthn {
        &self.webauthn
    }

    pub fn limits(&self) -> &RateLimits {
        &self.limits
    }

    pub fn mailer(&self) -> &Arc<dyn Mailer> {
        &self.mailer
    }

    /// The website (`uiOrigin`).
    pub fn ui_origin(&self) -> &Url {
        &self.ui_origin
    }

    /// The page a mailed link opens, before its fragment.
    pub fn verify_page(&self) -> &Url {
        &self.verify_page
    }

    /// The website's origin as an `Origin` header spells it, e.g. `https://queer-augsburg.de`.
    pub fn ui_origin_text(&self) -> &str {
        self.ui_web_origin.as_str()
    }

    /// `uiOrigin` and the allowed origins: the one set of origins that may make credentialed
    /// requests, for the origin guard, CORS and the editor's WebSocket alike.
    pub fn origins(&self) -> &[WebOrigin] {
        &self.origins
    }

    /// Whether an `Origin` header is one of [`Self::origins`], byte for byte.
    pub fn origin_allowed(&self, origin: &str) -> bool {
        self.origins
            .iter()
            .any(|allowed| allowed.as_str() == origin)
    }

    /// `Secure` on the cookie, and its `__Host-` name.
    pub fn secure_cookie(&self) -> bool {
        self.secure_cookie
    }

    pub fn trusted_proxies(&self) -> &[IpNet] {
        &self.trusted_proxies
    }

    /// `dev.enabled`.
    pub fn dev_enabled(&self) -> bool {
        self.dev_enabled
    }

    /// `auth.interosseaLegacyRoutes`.
    pub fn legacy_routes(&self) -> bool {
        self.legacy_routes
    }

    /// How often an open editor socket checks its session ([`EDITOR_CHECK_INTERVAL`]).
    pub fn editor_check_interval(&self) -> Duration {
        self.editor_check_interval
    }

    /// The decoy key, for a test that checks it is kept across starts.
    #[cfg(any(test, feature = "test-support"))]
    pub fn decoy_key(&self) -> [u8; 32] {
        self.decoy_key
    }

    /// The credential ids an email-first login names for an address without an account or
    /// without passkeys (`webauthn::decoy_credential_ids` under this server's decoy key).
    pub fn decoy_credential_ids(&self, folded_email: &str) -> Vec<Vec<u8>> {
        webauthn::decoy_credential_ids(&self.decoy_key, folded_email)
    }

    pub fn client_key(&self, peer: std::net::IpAddr, headers: &axum::http::HeaderMap) -> ClientKey {
        client_ip::client_key(peer, headers, &self.trusted_proxies)
    }

    /// Who asked for a mailed link, as `magic_link_tokens.requester` stores it.
    pub fn requester(&self, client: ClientKey) -> [u8; 32] {
        client.requester(&self.requester_key)
    }

    /// Sends a link mail in the background. Each takes from the server's mail budget while it
    /// lasts, whoever it is for (`RateLimits::take_mail`); one to an account goes out also when
    /// the budget is used up (links to its login address are capped per address in
    /// `store.rs`), one to an address without an account only within it. Returns whether it
    /// goes out. Held back mails are counted in the log, at most one line a minute: many of
    /// them mean somebody floods the login. The account notices do not come here
    /// (`notices.rs`).
    pub fn send_mail(&self, mail: mail::Mail, to: MailTo, what: &'static str) -> bool {
        match self.limits.take_mail(to) {
            rate_limit::MailBudget::Send => {
                mail::send_in_background(&*self.mailer, mail, what);
                true
            }
            rate_limit::MailBudget::HeldBack { held_back, log } => {
                if log {
                    eprintln!(
                        "auth: mail budget used up, a {what} mail held back ({held_back} since \
                         the start): somebody may be flooding the login"
                    );
                }
                false
            }
        }
    }

    /// Tells open editor sockets; nobody listening is fine.
    pub fn revoke(&self, revocation: Revocation) {
        let _ = self.revocations.send(revocation);
    }

    /// The logouts pushed from now on, for an editor socket.
    pub fn subscribe_revocations(&self) -> broadcast::Receiver<Revocation> {
        self.revocations.subscribe()
    }
}

pub fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// A fixed "now" for the tests of the login, which pass every time in: the store's unit tests
/// and the integration tests (`tests/auth_support`) count from the same one.
#[cfg(any(test, feature = "test-support"))]
pub const T0: i64 = 1_800_000_000_000;

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(ui_origin: &str, allowed: &[&str]) -> AuthSettings {
        AuthSettings {
            ui_origin: Url::parse(ui_origin).unwrap(),
            allowed_origins: allowed
                .iter()
                .map(|origin| WebOrigin::parse(origin).unwrap())
                .collect(),
            trusted_proxies: vec![],
            dev_enabled: false,
            legacy_routes: false,
            limits: RateLimitConfig::default(),
        }
    }

    fn context(ui_origin: &str, allowed: &[&str]) -> AuthContext {
        AuthContext::builder(
            settings(ui_origin, allowed),
            Arc::new(mail::RecordingMailer::default()),
        )
        .build([0; 32])
        .unwrap()
    }

    #[test]
    fn the_website_and_the_allowed_origins_pass_exactly() {
        let auth = context("https://queer-augsburg.de/", &["https://other.example"]);
        assert!(auth.origin_allowed("https://queer-augsburg.de"));
        assert!(auth.origin_allowed("https://other.example"));
        for origin in [
            "https://queer-augsburg.de/",
            "http://queer-augsburg.de",
            "https://mm.queer-augsburg.de",
            "https://accounts.queer-augsburg.de",
            "https://queer-augsburg.de.evil.example",
            "https://queer-augsburg.de:443",
            "HTTPS://QUEER-AUGSBURG.DE",
            "null",
            "",
        ] {
            assert!(!auth.origin_allowed(origin), "{origin}");
        }
        assert!(auth.secure_cookie());
        assert_eq!(auth.ui_origin_text(), "https://queer-augsburg.de");
    }

    /// One set: the website first, every allowed origin once, the website not twice.
    #[test]
    fn the_origins_are_the_website_and_the_allowed_ones_once() {
        let auth = context(
            "https://queer-augsburg.de",
            &[
                "https://queer-augsburg.de",
                "https://other.example",
                "https://other.example",
            ],
        );
        let origins: Vec<&str> = auth.origins().iter().map(WebOrigin::as_str).collect();
        assert_eq!(
            origins,
            ["https://queer-augsburg.de", "https://other.example"]
        );
        // Without allowed origins, the website alone.
        let auth = context("https://queer-augsburg.de", &[]);
        assert!(auth.origin_allowed("https://queer-augsburg.de"));
        assert_eq!(auth.origins().len(), 1);
    }

    #[test]
    fn plain_http_on_loopback_drops_secure() {
        let auth = context("http://localhost:20431", &[]);
        assert!(!auth.secure_cookie());
        assert!(auth.origin_allowed("http://localhost:20431"));
    }

    /// Day step 4 of the rollout stops unless the new server logs these lines word for word.
    #[test]
    fn day_step_4_expects_the_start_lines_as_the_server_logs_them() {
        let script = include_str!("../../../deployment/own-auth/day4-server.sh");
        let wanted = |name: &str| -> &str {
            let prefix = format!("{name}='");
            script
                .lines()
                .find_map(|line| line.strip_prefix(prefix.as_str())?.strip_suffix('\''))
                .unwrap_or_else(|| panic!("day4-server.sh sets no {name}='…'"))
        };
        assert_eq!(
            wanted("PROXIES_WANT"),
            trusted_proxies_log_line(&["192.168.160.27/32".parse().unwrap()])
        );
        assert_eq!(wanted("LEGACY_WANT"), LEGACY_ROUTES_LOG_LINE);
    }

    #[test]
    fn the_trusted_proxies_are_logged_at_the_start() {
        assert_eq!(
            trusted_proxies_log_line(&[]),
            "auth: trusted proxies: none (X-Forwarded-For is never read)"
        );
        let proxies = [
            "192.168.160.27/32".parse().unwrap(),
            "fd4d:6169:6c63:6f78::/64".parse().unwrap(),
        ];
        assert_eq!(
            trusted_proxies_log_line(&proxies),
            "auth: trusted proxies: 192.168.160.27/32, fd4d:6169:6c63:6f78::/64 \
             (X-Forwarded-For is read from these peers only)"
        );
    }

    #[test]
    fn an_auth_is_a_user_with_a_session_or_nobody() {
        let nobody = Auth::anonymous();
        assert_eq!(nobody, Auth::default());
        assert_eq!(nobody.user_id(), None);
        assert_eq!(nobody.session(), None);
        let user = SessionUser {
            user_id: "u".to_string(),
            session: session(5),
        };
        let auth = Auth::logged_in(user.clone());
        assert_eq!(auth.user_id(), Some("u"));
        assert_eq!(auth.session(), Some(session(5)));
        assert_eq!(auth.into_user(), Some(user));
    }

    #[test]
    fn passkey_names_are_trimmed_and_limited() {
        assert_eq!(passkey_name("  iPhone  ").as_deref(), Some("iPhone"));
        assert_eq!(
            passkey_name(&"ü".repeat(64)).map(|name| name.chars().count()),
            Some(64)
        );
        assert_eq!(passkey_name("🌈").as_deref(), Some("🌈"));
        for bad in ["", "   ", "a\nb", "a\u{0}", "\u{7f}", &"x".repeat(65)] {
            assert_eq!(passkey_name(bad), None, "{bad:?}");
        }
    }

    #[derive(serde::Deserialize)]
    struct NameCases {
        max_chars: usize,
        message: String,
        cases: Vec<NameCase>,
    }

    #[derive(serde::Deserialize)]
    struct NameCase {
        name: String,
        value: String,
        stored: Option<String>,
    }

    /// The website checks a name before the passkey dialog with the same cases, so a name it
    /// lets through is never refused after the authenticator made the passkey.
    #[test]
    fn every_shared_passkey_name_case() {
        let cases: NameCases =
            serde_json::from_str(include_str!("../passkey_name_cases.json")).unwrap();
        assert_eq!(cases.max_chars, MAX_PASSKEY_NAME_CHARS);
        assert_eq!(
            cases.message,
            crate::types::AuthErrorCode::InvalidName.message()
        );
        for case in &cases.cases {
            assert_eq!(passkey_name(&case.value), case.stored, "{}", case.name);
        }
        let lengths: Vec<usize> = cases
            .cases
            .iter()
            .filter(|case| case.name.ends_with(" chars"))
            .map(|case| case.value.chars().count())
            .collect();
        assert_eq!(
            lengths,
            [
                MAX_PASSKEY_NAME_CHARS,
                MAX_PASSKEY_NAME_CHARS + 1,
                MAX_PASSKEY_NAME_CHARS,
                MAX_PASSKEY_NAME_CHARS + 1
            ]
        );
    }

    fn session(created_at: i64) -> SessionRef {
        SessionRef {
            id: 1,
            created_at,
            method: SessionMethod::MagicLink,
            expires_at: created_at + SESSION_IDLE_MS,
        }
    }

    #[test]
    fn a_login_is_recent_for_fifteen_minutes() {
        assert_eq!(RECENT_LOGIN_MS, 900_000);
        let login = session(1_000);
        assert!(require_recent_login(&login, 1_000).is_ok());
        assert!(require_recent_login(&login, 1_000 + RECENT_LOGIN_MS).is_ok());
        assert!(matches!(
            require_recent_login(&login, 1_000 + RECENT_LOGIN_MS + 1),
            Err(error::AuthError::Code(
                crate::types::AuthErrorCode::ReauthRequired
            ))
        ));
        assert_eq!(login.recent_login_left_ms(1_000), RECENT_LOGIN_MS);
        assert_eq!(
            login.recent_login_left_ms(1_000 + MINUTE_MS),
            RECENT_LOGIN_MS - MINUTE_MS
        );
        assert_eq!(login.recent_login_left_ms(1_000 + RECENT_LOGIN_MS), 0);
        assert_eq!(login.recent_login_left_ms(1_000 + 2 * RECENT_LOGIN_MS), 0);
    }

    #[test]
    fn the_lifetimes_the_privacy_notice_states() {
        assert_eq!(MINUTE_MS, 60_000);
        assert_eq!(HOUR_MS, 3_600_000);
        assert_eq!(DAY_MS, 86_400_000);
        assert_eq!(SESSION_IDLE_MS, 2_592_000_000);
        assert_eq!(SESSION_ABSOLUTE_MS, 7_776_000_000);
        assert_eq!(MAGIC_LINK_LIFETIME_MS, 600_000);
        assert_eq!(CEREMONY_LIFETIME_MS, 360_000);
    }
}
