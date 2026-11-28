//! Limits of the login routes, in memory: one process, and a restart only gives a client a
//! fresh allowance. The per-address limits of mailed links are in the database (`store.rs`),
//! where they hold across restarts and are exact under concurrency. The numbers come from the
//! config's `auth.limits` ([`RateLimitConfig`], today's values as its defaults).
//!
//! Three layers: per client (an IPv4 address or an IPv6 /64), per IPv6 /48 (a site: whoever
//! holds a whole /48, e.g. from a tunnel broker, has 65,536 /64s, but only one /48), and for
//! the whole server (passkey login starts, and the link mails, which go through the mailcow
//! of every other service of the owner and must never turn it into a spam source). The mail
//! that confirms saved member data has a fourth instead of the server's: per account
//! ([`RateLimits::take_member_mail`]).
//!
//! A request counts only where every layer it passes through lets it pass: one that a layer
//! refuses takes nothing from the others, and a client its site refuses is not remembered. So
//! a /64 over its own limit cannot use up its site's shared allowance, a site over its limit
//! cannot fill memory with its /64s, and a mail held back by the hour's budget leaves the
//! minute's budget as it was.
//!
//! The server-wide limits are shared by everybody, so whatever one client can use up there is
//! taken from every member: a link to an account's own login address is therefore never held
//! back by the mail budget, and a stranger flooding made-up addresses cannot hold back a
//! member's link. It still takes from the budget like any other link whenever the budget has a
//! mail left: the budget is shared and anyone can watch it through a mailbox of their own, so
//! it must end up the same after a request whatever the address is. If a link to an account
//! left the budget untouched, a request for a probed address followed by one for the prober's
//! own fresh address would tell, through whether the second mail came, whether the probed
//! address has an account. Only what happens to the one mail itself differs (an account's goes
//! out anyway), and that mail goes to the probed address, which the prober cannot read.
//!
//! The account notices never touch the budget (`notices.rs`): only the account's own session
//! or the owner can cause one, and they are bounded per recipient (one mail every ten
//! minutes). Links to accounts are bounded per address (twenty an hour, `store.rs`). Neither
//! bounds the server's total, since anyone can make accounts, one link each: what remains is
//! bounded by the per-client limits, e.g. one IPv4 client asking for links to accounts it
//! made, ten a minute, gets up to 600 mails an hour into its own mailboxes (an owner's
//! trade-off). The login-ceremony cap is set far above what a handful of clients can reach
//! within their own allowances.
//!
//! Each limit is the generic cell rate algorithm (GCRA): `n` per period at once, then one more
//! every `period / n`. A client whose allowance is full again has nothing left to remember and
//! is forgotten by [`RateLimits::retain_recent`], which the housekeeping runs every minute.

use super::client_ip::ClientKey;
use crate::config::RateLimitConfig;
use std::collections::HashMap;
use std::num::NonZeroU32;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

const MINUTE: Duration = Duration::from_secs(60);
const HOUR: Duration = Duration::from_secs(3600);
/// The period `auth.limits.memberMailsPerHour` counts in, for a client and for an account
/// alike. The privacy notice states it (`policy::AuthPolicy`).
pub const MEMBER_MAIL_PERIOD: Duration = HOUR;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Limit {
    LinkRequest,
    LinkUse,
    PasskeyStep,
    /// The mail that confirms saved member data ([`RateLimits::take_member_mail`]).
    MemberMail,
}

/// One value per [`Limit`], by name: a limit cannot be read under another's position.
#[derive(Debug)]
struct PerLimit<T> {
    link_request: T,
    link_use: T,
    passkey_step: T,
    member_mail: T,
}

impl<T> PerLimit<T> {
    fn new(make: impl Fn(Limit) -> T) -> Self {
        Self {
            link_request: make(Limit::LinkRequest),
            link_use: make(Limit::LinkUse),
            passkey_step: make(Limit::PasskeyStep),
            member_mail: make(Limit::MemberMail),
        }
    }

    fn get(&self, limit: Limit) -> &T {
        match limit {
            Limit::LinkRequest => &self.link_request,
            Limit::LinkUse => &self.link_use,
            Limit::PasskeyStep => &self.passkey_step,
            Limit::MemberMail => &self.member_mail,
        }
    }

    fn all(&self) -> [&T; 4] {
        [
            &self.link_request,
            &self.link_use,
            &self.passkey_step,
            &self.member_mail,
        ]
    }
}

/// Who a link mail goes to, which decides whether the server's mail budget may hold it back.
/// Both take from the budget alike ([`RateLimits::take_mail`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MailTo {
    /// The login address of an account. Never held back by the budget, which a stranger could
    /// use up; bounded per address instead (twenty links an hour by the caps of `store.rs`).
    /// Accounts cost one link each to make, so their number bounds nothing; the per-client
    /// limits do.
    Account,
    /// An address no account has: whoever asks can choose it, so these could make the
    /// server a spam source for third parties. Held back once the budget is used up.
    NoAccount,
}

/// Whether a mail may go out ([`RateLimits::take_mail`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MailBudget {
    Send,
    /// Over the server's budget. `log` is true for at most one of these a minute, which then
    /// names `held_back`, the count since the start.
    HeldBack {
        held_back: u64,
        log: bool,
    },
}

/// The clock of the limits, in nanoseconds since the limits were made: the real, monotonic
/// one, or in a test one that stands still until the test moves it ([`StoppedClock`]), so a
/// limit used up stays used up however slow the runner is.
#[derive(Clone, Debug)]
pub enum LimitClock {
    Real(Instant),
    #[cfg(any(test, feature = "test-support"))]
    Stopped(StoppedClock),
}

impl LimitClock {
    pub fn real() -> Self {
        Self::Real(Instant::now())
    }

    fn now(&self) -> u64 {
        match self {
            Self::Real(start) => nanos(start.elapsed()),
            #[cfg(any(test, feature = "test-support"))]
            Self::Stopped(clock) => clock.0.load(Ordering::SeqCst),
        }
    }
}

/// A clock that moves only by [`StoppedClock::advance`]; clones share the time.
#[cfg(any(test, feature = "test-support"))]
#[derive(Clone, Debug, Default)]
pub struct StoppedClock(std::sync::Arc<AtomicU64>);

#[cfg(any(test, feature = "test-support"))]
impl StoppedClock {
    pub fn advance(&self, by: Duration) {
        self.0.fetch_add(nanos(by), Ordering::SeqCst);
    }
}

fn nanos(duration: Duration) -> u64 {
    u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX)
}

/// One rate: `count` per `period` at once, then one more every `period / count`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Rate {
    /// Nanoseconds between two requests at the steady rate.
    interval: u64,
    /// How far ahead of now the next free time may run: `count` intervals, the burst.
    tolerance: u64,
}

impl Rate {
    fn new(count: NonZeroU32, period: Duration) -> Self {
        let interval = nanos(period) / u64::from(count.get());
        Self {
            interval,
            tolerance: interval.saturating_mul(u64::from(count.get())),
        }
    }

    /// `next_free` is when the key's allowance is full again (`None`: it is). Returns the
    /// value after one more request at `now`, or how long until one is allowed.
    fn admit(self, next_free: Option<u64>, now: u64) -> Result<u64, u64> {
        let after = next_free
            .unwrap_or(now)
            .max(now)
            .saturating_add(self.interval);
        if after - now <= self.tolerance {
            Ok(after)
        } else {
            Err(after - now - self.tolerance)
        }
    }
}

/// The clients and sites of one limit, under one lock, so a request is counted in both or in
/// neither.
#[derive(Debug, Default)]
struct Remembered {
    clients: HashMap<ClientKey, u64>,
    sites: HashMap<ClientKey, u64>,
}

#[derive(Debug)]
struct PerClient {
    client: Rate,
    site: Rate,
    remembered: Mutex<Remembered>,
}

impl PerClient {
    /// Counts one request of the client and its site if both, and then `also` (a further
    /// layer, which counts itself if it admits), admit it; otherwise nothing is counted.
    /// `also` runs under this limit's lock, so it must not take it.
    fn check(
        &self,
        client: ClientKey,
        now: u64,
        also: impl FnOnce() -> Result<(), u64>,
    ) -> Result<(), u64> {
        let mut remembered = lock(&self.remembered);
        let for_client = self
            .client
            .admit(remembered.clients.get(&client).copied(), now);
        let for_site = client.site().map(|site| {
            (
                site,
                self.site.admit(remembered.sites.get(&site).copied(), now),
            )
        });
        match (for_client, for_site) {
            (Ok(client_next), None) => {
                also()?;
                remembered.clients.insert(client, client_next);
                Ok(())
            }
            (Ok(client_next), Some((site, Ok(site_next)))) => {
                also()?;
                remembered.clients.insert(client, client_next);
                remembered.sites.insert(site, site_next);
                Ok(())
            }
            (Ok(_), Some((_, Err(wait)))) | (Err(wait), None | Some((_, Ok(_)))) => Err(wait),
            (Err(client_wait), Some((_, Err(site_wait)))) => Err(client_wait.max(site_wait)),
        }
    }
}

/// One limit for the whole server.
#[derive(Debug)]
struct Shared {
    rate: Rate,
    next_free: Mutex<Option<u64>>,
}

impl Shared {
    fn new(rate: Rate) -> Self {
        Self {
            rate,
            next_free: Mutex::new(None),
        }
    }

    fn check(&self, now: u64) -> Result<(), u64> {
        let mut next_free = lock(&self.next_free);
        *next_free = Some(self.rate.admit(*next_free, now)?);
        Ok(())
    }
}

/// One limit per account, by user id.
#[derive(Debug)]
struct PerAccount {
    rate: Rate,
    next_free: Mutex<HashMap<String, u64>>,
}

impl PerAccount {
    fn check(&self, account: &str, now: u64) -> Result<(), u64> {
        let mut next_free = lock(&self.next_free);
        let after = self.rate.admit(next_free.get(account).copied(), now)?;
        next_free.insert(account.to_string(), after);
        Ok(())
    }
}

/// The server's mail budget: a minute's and an hour's, taken together or not at all.
#[derive(Debug)]
struct MailBudgets {
    minute: Rate,
    hour: Rate,
    next_free: Mutex<(Option<u64>, Option<u64>)>,
}

impl MailBudgets {
    fn take(&self, now: u64) -> bool {
        let mut next_free = lock(&self.next_free);
        let (minute, hour) = *next_free;
        match (self.minute.admit(minute, now), self.hour.admit(hour, now)) {
            (Ok(minute), Ok(hour)) => {
                *next_free = (Some(minute), Some(hour));
                true
            }
            _ => false,
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub struct RateLimits {
    clock: LimitClock,
    per_client: PerLimit<PerClient>,
    member_mail_accounts: PerAccount,
    login_ceremonies: Shared,
    mails: MailBudgets,
    held_back_log: Shared,
    held_back: AtomicU64,
}

impl RateLimits {
    pub fn new(config: &RateLimitConfig) -> Self {
        Self::with_clock(config, LimitClock::real())
    }

    pub(crate) fn with_clock(config: &RateLimitConfig, clock: LimitClock) -> Self {
        let per_minute = |count: NonZeroU32| Rate::new(count, MINUTE);
        Self {
            clock,
            per_client: PerLimit::new(|limit| {
                let (count, period) = match limit {
                    Limit::LinkRequest => (config.link_requests_per_minute, MINUTE),
                    Limit::LinkUse => (config.link_uses_per_minute, MINUTE),
                    Limit::PasskeyStep => (config.passkey_steps_per_minute, MINUTE),
                    Limit::MemberMail => (config.member_mails_per_hour, MEMBER_MAIL_PERIOD),
                };
                PerClient {
                    client: Rate::new(count, period),
                    site: Rate::new(count.saturating_mul(config.site_factor), period),
                    remembered: Mutex::default(),
                }
            }),
            member_mail_accounts: PerAccount {
                rate: Rate::new(config.member_mails_per_hour, MEMBER_MAIL_PERIOD),
                next_free: Mutex::default(),
            },
            login_ceremonies: Shared::new(per_minute(config.login_ceremonies_per_minute)),
            mails: MailBudgets {
                minute: per_minute(config.mails_per_minute),
                hour: Rate::new(config.mails_per_hour, HOUR),
                next_free: Mutex::default(),
            },
            held_back_log: Shared::new(per_minute(NonZeroU32::MIN)),
            held_back: AtomicU64::new(0),
        }
    }

    /// Counts one request of the client, and of its /48 for IPv6, if both allow it. `Err`
    /// carries the seconds until the next one is allowed (at least 1), for `Retry-After`.
    pub fn check(&self, limit: Limit, client: ClientKey) -> Result<(), u64> {
        self.per_client
            .get(limit)
            .check(client, self.clock.now(), || Ok(()))
            .map_err(whole_seconds)
    }

    /// Counts one passkey login start: a passkey step of the client (and its site), and one of
    /// the whole server's login starts, all of them or none. A start the server's cap refuses
    /// leaves the client's steps as they were.
    pub fn check_login_start(&self, client: ClientKey) -> Result<(), u64> {
        let now = self.clock.now();
        self.per_client
            .get(Limit::PasskeyStep)
            .check(client, now, || self.login_ceremonies.check(now))
            .map_err(whole_seconds)
    }

    /// Whether the mail confirming saved member data may go out: one of the client's (and its
    /// site's) and one of the account's, both or neither. The route needs only a session, which
    /// anyone with a mailbox can have, and each call would otherwise be a mail.
    pub fn take_member_mail(&self, client: ClientKey, account: &str) -> bool {
        let now = self.clock.now();
        self.per_client
            .get(Limit::MemberMail)
            .check(client, now, || {
                self.member_mail_accounts.check(account, now)
            })
            .is_ok()
    }

    /// Takes one mail of the server's budget, if there is one left, whoever the mail is for;
    /// a mail to an account goes out also when none is left. The budget is shared and anyone
    /// can watch it through a mailbox of their own, so what a request does to it must not
    /// depend on whether the address has an account.
    pub fn take_mail(&self, to: MailTo) -> MailBudget {
        if self.mails.take(self.clock.now()) || to == MailTo::Account {
            return MailBudget::Send;
        }
        let held_back = self.held_back.fetch_add(1, Ordering::Relaxed) + 1;
        let log = self.held_back_log.check(self.clock.now()).is_ok();
        MailBudget::HeldBack { held_back, log }
    }

    /// Mails held back by the budget since the start.
    pub fn held_back(&self) -> u64 {
        self.held_back.load(Ordering::Relaxed)
    }

    /// Forgets clients and sites whose allowance is full again: remembering them changes
    /// nothing, and a scan from many addresses must not keep the maps grown.
    pub fn retain_recent(&self) {
        let now = self.clock.now();
        for limit in self.per_client.all() {
            let mut remembered = lock(&limit.remembered);
            remembered.clients.retain(|_, next_free| *next_free > now);
            remembered.sites.retain(|_, next_free| *next_free > now);
            remembered.clients.shrink_to_fit();
            remembered.sites.shrink_to_fit();
        }
        let mut accounts = lock(&self.member_mail_accounts.next_free);
        accounts.retain(|_, next_free| *next_free > now);
        accounts.shrink_to_fit();
    }

    /// Clients, sites and accounts currently remembered, over all limits.
    #[cfg(any(test, feature = "test-support"))]
    pub fn len(&self) -> usize {
        self.per_client
            .all()
            .iter()
            .map(|limit| {
                let remembered = lock(&limit.remembered);
                remembered.clients.len() + remembered.sites.len()
            })
            .sum::<usize>()
            + lock(&self.member_mail_accounts.next_free).len()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Rounded up, at least 1.
fn whole_seconds(wait_nanos: u64) -> u64 {
    let wait = Duration::from_nanos(wait_nanos);
    (wait.as_secs() + u64::from(wait.subsec_nanos() > 0)).max(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::IpAddr;

    fn client(text: &str) -> ClientKey {
        ClientKey::Address(text.parse::<IpAddr>().unwrap())
    }

    fn defaults() -> RateLimitConfig {
        RateLimitConfig::default()
    }

    fn n(value: u32) -> NonZeroU32 {
        NonZeroU32::new(value).unwrap()
    }

    fn stopped_with(config: &RateLimitConfig) -> (RateLimits, StoppedClock) {
        let clock = StoppedClock::default();
        let limits = RateLimits::with_clock(config, LimitClock::Stopped(clock.clone()));
        (limits, clock)
    }

    fn stopped() -> (RateLimits, StoppedClock) {
        stopped_with(&defaults())
    }

    const LINK_REQUESTS_PER_MINUTE: u32 = 10;
    const LINK_USES_PER_MINUTE: u32 = 30;
    const PASSKEY_STEPS_PER_MINUTE: u32 = 20;
    const SITE_FACTOR: u32 = 3;
    const LOGIN_CEREMONIES_PER_MINUTE: u32 = 3000;
    const MAILS_PER_MINUTE: u32 = 30;
    const MAILS_PER_HOUR: u32 = 200;
    const MEMBER_MAILS_PER_HOUR: u32 = 6;

    #[test]
    fn the_defaults_are_the_limits_the_login_was_designed_with() {
        let config = defaults();
        for (value, expected) in [
            (config.link_requests_per_minute, LINK_REQUESTS_PER_MINUTE),
            (config.link_uses_per_minute, LINK_USES_PER_MINUTE),
            (config.passkey_steps_per_minute, PASSKEY_STEPS_PER_MINUTE),
            (config.site_factor, SITE_FACTOR),
            (
                config.login_ceremonies_per_minute,
                LOGIN_CEREMONIES_PER_MINUTE,
            ),
            (config.mails_per_minute, MAILS_PER_MINUTE),
            (config.mails_per_hour, MAILS_PER_HOUR),
            (config.member_mails_per_hour, MEMBER_MAILS_PER_HOUR),
        ] {
            assert_eq!(value.get(), expected);
        }
    }

    #[test]
    fn each_limit_allows_its_number_per_minute_then_names_the_wait() {
        let (limits, clock) = stopped();
        let a = client("198.51.100.7");
        for (limit, allowed) in [
            (Limit::LinkRequest, LINK_REQUESTS_PER_MINUTE),
            (Limit::LinkUse, LINK_USES_PER_MINUTE),
            (Limit::PasskeyStep, PASSKEY_STEPS_PER_MINUTE),
        ] {
            for _ in 0..allowed {
                assert_eq!(limits.check(limit, a), Ok(()), "{limit:?}");
            }
            let wait = limits.check(limit, a).unwrap_err();
            assert_eq!(wait, u64::from(60 / allowed), "{limit:?}");
        }
        // Other clients and the shared proxy key have their own allowance.
        assert_eq!(
            limits.check(Limit::LinkRequest, client("198.51.100.8")),
            Ok(())
        );
        assert_eq!(
            limits.check(Limit::LinkRequest, ClientKey::UnknownBehindProxy),
            Ok(())
        );
        // One more after the replenish interval, not two.
        clock.advance(Duration::from_secs(6));
        assert_eq!(limits.check(Limit::LinkRequest, a), Ok(()));
        assert!(limits.check(Limit::LinkRequest, a).is_err());
    }

    /// Every number of `auth.limits` is the limit it names.
    #[test]
    fn the_configured_numbers_are_the_limits() {
        let (limits, clock) = stopped_with(&RateLimitConfig {
            link_requests_per_minute: n(2),
            link_uses_per_minute: n(4),
            passkey_steps_per_minute: n(3),
            site_factor: n(2),
            login_ceremonies_per_minute: n(6),
            mails_per_minute: n(1),
            mails_per_hour: n(2),
            member_mails_per_hour: n(5),
        });
        let a = client("198.51.100.7");
        for (limit, allowed) in [
            (Limit::LinkRequest, 2),
            (Limit::LinkUse, 4),
            (Limit::PasskeyStep, 3),
        ] {
            for _ in 0..allowed {
                assert_eq!(limits.check(limit, a), Ok(()), "{limit:?}");
            }
            assert!(limits.check(limit, a).is_err(), "{limit:?}");
        }
        // /64s of one /48 at two each: the site's four.
        let mut passed = 0;
        for i in 0..10u32 {
            let key = client(&format!("2001:db8:7:{i:x}::"));
            passed += u32::from(limits.check(Limit::LinkRequest, key).is_ok());
        }
        assert_eq!(passed, 4);
        for i in 0..6 {
            limits
                .check_login_start(client(&format!("192.0.2.{i}")))
                .unwrap();
        }
        assert!(limits.check_login_start(client("192.0.2.6")).is_err());
        assert_eq!(limits.take_mail(MailTo::NoAccount), MailBudget::Send);
        assert!(matches!(
            limits.take_mail(MailTo::NoAccount),
            MailBudget::HeldBack { .. }
        ));
        clock.advance(MINUTE);
        assert_eq!(limits.take_mail(MailTo::NoAccount), MailBudget::Send);
        clock.advance(MINUTE);
        // The hour's two are used up.
        assert!(matches!(
            limits.take_mail(MailTo::NoAccount),
            MailBudget::HeldBack { .. }
        ));
    }

    #[test]
    fn the_wait_is_rounded_up_to_whole_seconds_and_at_least_one() {
        let (limits, clock) = stopped();
        let a = client("198.51.100.7");
        for _ in 0..PASSKEY_STEPS_PER_MINUTE {
            limits.check(Limit::PasskeyStep, a).unwrap();
        }
        clock.advance(Duration::from_millis(2_500));
        // 3 s per step, 2.5 s gone: 0.5 s left, which is 1.
        assert_eq!(limits.check(Limit::PasskeyStep, a), Err(1));
        clock.advance(Duration::from_millis(400));
        assert_eq!(limits.check(Limit::PasskeyStep, a), Err(1));
        let (limits, clock) = stopped();
        for _ in 0..LINK_REQUESTS_PER_MINUTE {
            limits.check(Limit::LinkRequest, a).unwrap();
        }
        clock.advance(Duration::from_millis(100));
        assert_eq!(limits.check(Limit::LinkRequest, a), Err(6));
    }

    #[test]
    fn an_ipv6_site_shares_three_clients_worth() {
        let (limits, clock) = stopped();
        // Every request from another /64 of one /48: each /64 has its own allowance, the /48
        // stops them at three clients' worth.
        let mut passed = 0;
        for i in 0..100u32 {
            let key = client(&format!("2001:db8:7:{i:x}::"));
            if limits.check(Limit::LinkRequest, key).is_ok() {
                passed += 1;
            }
        }
        assert_eq!(passed, LINK_REQUESTS_PER_MINUTE * SITE_FACTOR);
        // Another /48 is not affected; IPv4 has no site.
        assert_eq!(
            limits.check(Limit::LinkRequest, client("2001:db8:8::")),
            Ok(())
        );
        assert_eq!(client("198.51.100.7").site(), None);
        for _ in 0..LINK_REQUESTS_PER_MINUTE {
            limits
                .check(Limit::LinkRequest, client("198.51.100.7"))
                .unwrap();
        }
        assert!(limits
            .check(Limit::LinkRequest, client("198.51.100.7"))
            .is_err());
        clock.advance(MINUTE);
        assert_eq!(
            limits.check(Limit::LinkRequest, client("2001:db8:7:1000::")),
            Ok(())
        );
    }

    /// A refused request takes nothing anywhere: a /64 over its own limit leaves its site's
    /// allowance to the other /64s, and a site over its limit remembers none of the /64s it
    /// refused.
    #[test]
    fn a_refused_request_counts_nowhere() {
        let (limits, _clock) = stopped();
        let hammering = client("2001:db8:7:1::");
        for _ in 0..LINK_REQUESTS_PER_MINUTE {
            limits.check(Limit::LinkRequest, hammering).unwrap();
        }
        for _ in 0..1000 {
            assert!(limits.check(Limit::LinkRequest, hammering).is_err());
        }
        // The site still has two clients' worth for its other /64s.
        let mut others = 0;
        for i in 2..100u32 {
            let key = client(&format!("2001:db8:7:{i:x}::"));
            others += u32::from(limits.check(Limit::LinkRequest, key).is_ok());
        }
        assert_eq!(others, LINK_REQUESTS_PER_MINUTE * (SITE_FACTOR - 1));
        // The site is used up now: a scan of its 65,536 /64s leaves nothing behind.
        let before = limits.len();
        for i in 0..=0xffffu32 {
            let key = client(&format!("2001:db8:7:{i:x}::"));
            assert!(limits.check(Limit::LinkRequest, key).is_err());
        }
        assert_eq!(limits.len(), before);
    }

    /// The mail confirming member data: per client and per account, each refusal taking from
    /// neither, and an hour's allowance given back one mail every ten minutes.
    #[test]
    fn member_mails_are_limited_per_client_and_per_account() {
        let (limits, clock) = stopped();
        let a = client("198.51.100.1");
        for _ in 0..MEMBER_MAILS_PER_HOUR {
            assert!(limits.take_member_mail(a, "u1"));
        }
        assert!(!limits.take_member_mail(a, "u1"));
        // The client is used up for every account; the other account keeps its own.
        assert!(!limits.take_member_mail(a, "u2"));
        let b = client("198.51.100.2");
        for _ in 0..MEMBER_MAILS_PER_HOUR {
            assert!(limits.take_member_mail(b, "u2"));
        }
        // An account used up takes nothing from a client that asks for it.
        let c = client("198.51.100.3");
        for _ in 0..10 {
            assert!(!limits.take_member_mail(c, "u1"));
        }
        for _ in 0..MEMBER_MAILS_PER_HOUR {
            assert!(limits.take_member_mail(c, "u3"));
        }
        // An IPv6 site stops its /64s at three clients' worth.
        let mut passed = 0;
        for i in 0..10u32 {
            let key = client(&format!("2001:db8:9:{i:x}::"));
            for j in 0..MEMBER_MAILS_PER_HOUR {
                passed += u32::from(limits.take_member_mail(key, &format!("s{i}-{j}")));
            }
        }
        assert_eq!(passed, MEMBER_MAILS_PER_HOUR * SITE_FACTOR);
        clock.advance(Duration::from_secs(600));
        assert!(limits.take_member_mail(a, "u1"));
        assert!(!limits.take_member_mail(a, "u1"));
        // Forgotten once their allowance is full again.
        clock.advance(HOUR);
        limits.retain_recent();
        assert!(limits.is_empty());
    }

    /// A client of its own per start, `i` of up to 65,536.
    fn nth_client(i: u32) -> ClientKey {
        client(&format!("10.0.{}.{}", i / 256, i % 256))
    }

    #[test]
    fn the_server_starts_at_most_so_many_login_ceremonies_a_minute() {
        let (limits, clock) = stopped();
        for i in 0..LOGIN_CEREMONIES_PER_MINUTE {
            assert_eq!(limits.check_login_start(nth_client(i)), Ok(()));
        }
        assert_eq!(limits.check_login_start(nth_client(60_000)), Err(1));
        // One more every 20 ms.
        clock.advance(Duration::from_millis(20));
        assert_eq!(limits.check_login_start(nth_client(60_001)), Ok(()));
        assert!(limits.check_login_start(nth_client(60_002)).is_err());
    }

    /// A start the server's cap refuses takes nothing from the client or its site: afterwards
    /// it still has every passkey step of its minute.
    #[test]
    fn a_start_the_server_refuses_takes_no_step_of_the_client() {
        let (limits, _clock) = stopped();
        for i in 0..LOGIN_CEREMONIES_PER_MINUTE {
            limits.check_login_start(nth_client(i)).unwrap();
        }
        let refused = client("2001:db8:5:1::");
        for _ in 0..3 {
            assert!(limits.check_login_start(refused).is_err());
        }
        for _ in 0..PASSKEY_STEPS_PER_MINUTE {
            assert_eq!(limits.check(Limit::PasskeyStep, refused), Ok(()));
        }
        assert!(limits.check(Limit::PasskeyStep, refused).is_err());
        // Its site's other two clients' worth is untouched too.
        let mut others = 0;
        for i in 2..10u32 {
            let key = client(&format!("2001:db8:5:{i:x}::"));
            for _ in 0..PASSKEY_STEPS_PER_MINUTE {
                others += u32::from(limits.check(Limit::PasskeyStep, key).is_ok());
            }
        }
        assert_eq!(others, PASSKEY_STEPS_PER_MINUTE * (SITE_FACTOR - 1));
    }

    #[test]
    fn mails_have_a_budget_per_minute_and_per_hour() {
        let (limits, clock) = stopped();
        let mut sent = 0u32;
        let mut logged = Vec::new();
        for _ in 0..MAILS_PER_MINUTE + 5 {
            match limits.take_mail(MailTo::NoAccount) {
                MailBudget::Send => sent += 1,
                MailBudget::HeldBack { held_back, log } => logged.push((held_back, log)),
            }
        }
        assert_eq!(sent, MAILS_PER_MINUTE);
        // Counted every time, logged once a minute.
        assert_eq!(
            logged,
            [(1, true), (2, false), (3, false), (4, false), (5, false)]
        );
        // A request every second for two hours: the minute's budget would allow one every
        // two seconds, the hour's holds it to its number (after its first burst is used up).
        let mut per_hour = [0u32; 2];
        for second in 0..7200 {
            clock.advance(Duration::from_secs(1));
            if limits.take_mail(MailTo::NoAccount) == MailBudget::Send {
                per_hour[second / 3600] += 1;
            }
        }
        assert!(per_hour[0] > MAILS_PER_HOUR, "the burst: {per_hour:?}");
        assert!(
            (MAILS_PER_HOUR - 1..=MAILS_PER_HOUR + 1).contains(&per_hour[1]),
            "{per_hour:?}"
        );
        // Still held back, and the log line came once a minute meanwhile, not each time.
        assert!(matches!(
            limits.take_mail(MailTo::NoAccount),
            MailBudget::HeldBack { log: false, .. }
        ));
    }

    /// Mails the hour's budget holds back leave the minute's budget as it was, so the mail
    /// the hour gives back next goes out at once.
    #[test]
    fn a_mail_held_back_by_the_hour_takes_nothing_from_the_minute() {
        let (limits, clock) = stopped_with(&RateLimitConfig {
            mails_per_minute: n(2),
            mails_per_hour: n(2),
            ..defaults()
        });
        for _ in 0..2 {
            assert_eq!(limits.take_mail(MailTo::NoAccount), MailBudget::Send);
        }
        // The minute's budget is full again long before the hour gives one back (every
        // 30 minutes): two tries a second before it does are held back by the hour.
        clock.advance(Duration::from_secs(1799));
        for _ in 0..2 {
            assert!(matches!(
                limits.take_mail(MailTo::NoAccount),
                MailBudget::HeldBack { .. }
            ));
        }
        clock.advance(Duration::from_secs(1));
        assert_eq!(limits.take_mail(MailTo::NoAccount), MailBudget::Send);
    }

    /// One client inside its own allowance (a request every 100 ms, of which its limit lets
    /// ten a minute through) asks for links to ever new made-up addresses for two hours. A
    /// member asking every 10 s from the second hour on still gets every mail: the budget only
    /// holds back mails to addresses without an account.
    #[test]
    fn one_client_flooding_made_up_addresses_does_not_hold_back_a_members_mail() {
        let (limits, clock) = stopped();
        let attacker = client("198.51.100.66");
        let member = client("203.0.113.5");
        let (mut attacker_mails, mut member_asked, mut member_mails) = (0u32, 0u32, 0u32);
        for tick in 0..72_000u32 {
            clock.advance(Duration::from_millis(100));
            if limits.check(Limit::LinkRequest, attacker).is_ok()
                && limits.take_mail(MailTo::NoAccount) == MailBudget::Send
            {
                attacker_mails += 1;
            }
            if tick >= 36_000 && tick % 100 == 0 && limits.check(Limit::LinkRequest, member).is_ok()
            {
                member_asked += 1;
                if limits.take_mail(MailTo::Account) == MailBudget::Send {
                    member_mails += 1;
                }
            }
        }
        assert_eq!(member_asked, 360);
        assert_eq!(member_mails, member_asked);
        // The attacker's made-up addresses stay within the budget: the hour's burst and two
        // hours of its refill.
        assert!(attacker_mails <= 3 * MAILS_PER_HOUR, "{attacker_mails}");
        // Still empty for the attacker.
        assert!(matches!(
            limits.take_mail(MailTo::NoAccount),
            MailBudget::HeldBack { .. }
        ));
    }

    /// The budget is shared, and anyone can watch it through mailboxes of their own. A link
    /// to an account must leave it as a link to any other address does, at every state of
    /// it, or a request for a probed address followed by requests for the prober's own fresh
    /// addresses tells whether the probed one has an account. Only the one mail itself
    /// differs: an account's goes out anyway.
    #[test]
    fn a_link_to_an_account_leaves_the_budget_as_any_link_does() {
        // How the budget is used before the probe: (mails asked for at once, then one a
        // second for this many seconds, then this long nothing).
        let states: [(u32, u64, u64); 6] = [
            (0, 0, 0),
            (MAILS_PER_MINUTE - 1, 0, 0),
            (MAILS_PER_MINUTE + 5, 0, 0),
            // Used up, then exactly one mail of the minute's budget back.
            (MAILS_PER_MINUTE + 5, 0, 2_000),
            // The hour's budget used up too, then one of each back.
            (0, 3_600, 0),
            (0, 3_600, 18_000),
        ];
        for (burst, seconds, pause_ms) in states {
            let probe = |to: MailTo| {
                let (limits, clock) = stopped();
                for _ in 0..burst {
                    limits.take_mail(MailTo::NoAccount);
                }
                for _ in 0..seconds {
                    clock.advance(Duration::from_secs(1));
                    limits.take_mail(MailTo::NoAccount);
                }
                clock.advance(Duration::from_millis(pause_ms));
                let probed = limits.take_mail(to);
                // What the prober's own fresh addresses get next: at once, and for ten
                // minutes after.
                let mut seen = vec![limits.take_mail(MailTo::NoAccount) == MailBudget::Send];
                for _ in 0..600 {
                    clock.advance(Duration::from_secs(1));
                    seen.push(limits.take_mail(MailTo::NoAccount) == MailBudget::Send);
                }
                (probed, seen)
            };
            let (account, after_account) = probe(MailTo::Account);
            let (_, after_nobody) = probe(MailTo::NoAccount);
            let state = (burst, seconds, pause_ms);
            assert_eq!(account, MailBudget::Send, "{state:?}");
            assert_eq!(after_account, after_nobody, "{state:?}");
        }
    }

    /// Fifteen IPv4 clients at their full passkey allowance do not take the whole server's
    /// login starts: a member's start still passes while they do, for ten minutes, and the
    /// flooders get as many starts as without any server cap (their own limit is what stops
    /// them).
    #[test]
    fn a_few_clients_cannot_take_every_members_passkey_login() {
        let flood = |config: &RateLimitConfig| -> u32 {
            let (limits, clock) = stopped_with(config);
            let flooders: Vec<ClientKey> = (1..=15u8)
                .map(|last| client(&format!("198.51.100.{last}")))
                .collect();
            let member = client("203.0.113.5");
            let (mut flooder_starts, mut member_started) = (0u32, 0u32);
            // A tick of 50 ms: every flooder retries at once, each gets one start per 3 s.
            for tick in 0..12_000u32 {
                clock.advance(Duration::from_millis(50));
                for flooder in &flooders {
                    flooder_starts += u32::from(limits.check_login_start(*flooder).is_ok());
                }
                if tick % 200 == 0 {
                    assert_eq!(limits.check_login_start(member), Ok(()), "tick {tick}");
                    member_started += 1;
                }
            }
            assert_eq!(member_started, 60);
            flooder_starts
        };
        let uncapped = RateLimitConfig {
            login_ceremonies_per_minute: n(u32::MAX),
            ..defaults()
        };
        assert_eq!(flood(&defaults()), flood(&uncapped));
        // What it takes to reach the cap within one minute's allowances.
        assert_eq!(LOGIN_CEREMONIES_PER_MINUTE, 150 * PASSKEY_STEPS_PER_MINUTE);
        assert_eq!(
            LOGIN_CEREMONIES_PER_MINUTE,
            50 * PASSKEY_STEPS_PER_MINUTE * SITE_FACTOR
        );
    }

    /// The server's limits run on the real clock, a route test's on one that moves only when
    /// told.
    #[test]
    fn the_real_clock_moves_and_a_stopped_one_only_when_told() {
        let real = LimitClock::real();
        let before = real.now();
        std::thread::sleep(Duration::from_millis(5));
        assert!(real.now() - before >= nanos(Duration::from_millis(5)));
        let fake = StoppedClock::default();
        let stopped = LimitClock::Stopped(fake.clone());
        let at = stopped.now();
        std::thread::sleep(Duration::from_millis(5));
        assert_eq!(stopped.now(), at);
        fake.advance(Duration::from_secs(6));
        assert_eq!(stopped.now() - at, nanos(Duration::from_secs(6)));
        // A used-up limit on the stopped clock stays used up until it is moved.
        let limits = RateLimits::with_clock(&defaults(), LimitClock::Stopped(fake.clone()));
        let a = client("198.51.100.7");
        for _ in 0..LINK_REQUESTS_PER_MINUTE {
            limits.check(Limit::LinkRequest, a).unwrap();
        }
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(limits.check(Limit::LinkRequest, a), Err(6));
        fake.advance(Duration::from_secs(6));
        assert_eq!(limits.check(Limit::LinkRequest, a), Ok(()));
    }

    #[test]
    fn clients_with_a_full_allowance_again_are_forgotten() {
        let (limits, clock) = stopped();
        for last in 1..=50u8 {
            limits
                .check(Limit::LinkRequest, client(&format!("198.51.100.{last}")))
                .unwrap();
        }
        limits
            .check(Limit::PasskeyStep, client("203.0.113.1"))
            .unwrap();
        // An IPv6 client is remembered with its site.
        limits
            .check(Limit::LinkUse, client("2001:db8:1:2::"))
            .unwrap();
        assert_eq!(limits.len(), 53);
        limits.retain_recent();
        assert_eq!(limits.len(), 53, "still counting");
        // A link request's allowance is full 6 s after one request, a passkey step's 3 s, a
        // link use's 2 s: only the link requests are left at 5 s.
        clock.advance(Duration::from_secs(5));
        limits.retain_recent();
        assert_eq!(limits.len(), 50);
        clock.advance(Duration::from_secs(1));
        limits.retain_recent();
        assert!(limits.is_empty());
    }
}
