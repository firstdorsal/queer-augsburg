use anyhow::bail;
use lazy_static::lazy_static;
use serde::{Deserialize, Serialize};
use std::fs::read_to_string;
use std::num::NonZeroU32;
use url::Url;

const CONFIG_PATH: &str = "/config.yml";
const DEV_CONFIG_PATH: &str = "dev/config.yml";

lazy_static! {
    pub static ref SERVER_CONFIG: ServerConfig = read_config().unwrap();
}

pub fn read_config() -> anyhow::Result<ServerConfig> {
    let config_file = match read_to_string(CONFIG_PATH) {
        Ok(file) => file,
        Err(_) => {
            println!("Config file not found trying dev path");
            match read_to_string(DEV_CONFIG_PATH) {
                Ok(file) => file,
                Err(_) => bail!("Config file not found"),
            }
        }
    };

    parse_config(&replace_variables(config_file)?)
}

/// The config file after `replace_variables`, with every check a start must pass. The
/// errors name keys and positions, never a value.
pub fn parse_config(text: &str) -> anyhow::Result<ServerConfig> {
    let config: ServerConfig = serde_yaml::from_str(text)?;
    check_ui_origin(&config.ui_origin)?;
    check_auth(&config.auth)?;
    check_limits(&config.auth.limits)?;
    check_mail(&config.mail)?;
    if config.dev.log_mail && !config.dev.enabled {
        bail!("dev.logMail needs dev.enabled: the mail log is for a development server only");
    }
    check_dev_login(&config)?;
    Ok(config)
}

/// `dev.enabled` routes `POST /api/auth/dev_login/`, a session for any address without a mail
/// (accounts with capabilities included). It must be unreachable in production by the code, not only by
/// the template that never renders it: the website must be on this machine (`uiOrigin`
/// loopback) and the server must listen on a loopback address only.
fn check_dev_login(config: &ServerConfig) -> anyhow::Result<()> {
    if !config.dev.enabled {
        return Ok(());
    }
    if !is_loopback(&config.ui_origin) {
        bail!("dev.enabled needs a uiOrigin on this machine (localhost): it routes the dev login");
    }
    let listens_on_loopback = config
        .http
        .internal_address
        .parse::<std::net::SocketAddr>()
        .is_ok_and(|address| address.ip().is_loopback());
    if !listens_on_loopback {
        bail!(
            "dev.enabled needs http.internalAddress on a loopback address like [::1]:port: it \
             routes the dev login"
        );
    }
    Ok(())
}

/// Links to meeting pages are built from `uiOrigin` and published (meetings overview, iCal
/// feed), so a typo must stop the server instead of producing wrong links. It is also the
/// passkeys' relying party and decides the session cookie's `Secure`, so plain HTTP is
/// refused except on this machine (`localhost`, `*.localhost`, loopback addresses).
fn check_ui_origin(ui_origin: &Url) -> anyhow::Result<()> {
    if !matches!(ui_origin.scheme(), "https" | "http")
        || ui_origin.host_str().is_none()
        || ui_origin.path() != "/"
        || ui_origin.query().is_some()
        || ui_origin.fragment().is_some()
    {
        bail!(
            "uiOrigin must be the website's origin like https://queer-augsburg.de, not {ui_origin}"
        );
    }
    if ui_origin.scheme() == "http" && !is_loopback(ui_origin) {
        bail!("uiOrigin may be http:// only on this machine (localhost), not {ui_origin}");
    }
    Ok(())
}

fn is_loopback(url: &Url) -> bool {
    match url.host() {
        Some(url::Host::Domain(domain)) => {
            let domain = domain.to_ascii_lowercase();
            domain == "localhost" || domain.ends_with(".localhost")
        }
        Some(url::Host::Ipv4(address)) => address.is_loopback(),
        Some(url::Host::Ipv6(address)) => address.is_loopback(),
        None => false,
    }
}

/// The shortest prefixes a trusted proxy may have without `auth.allowBroadTrustedProxies`: at
/// most an IPv4 /24 or an IPv6 /64, one Docker network.
const MIN_IPV4_PREFIX_LEN: u8 = 24;
const MIN_IPV6_PREFIX_LEN: u8 = 64;

/// Capabilities are set on the admin page or by SQL only. A config that has the key
/// `auth.adminEmails` is refused, so a stale file is noticed at the start instead of an
/// operator believing the listed accounts are given every capability.
///
/// Every address in `auth.trustedProxies` may name any client in `X-Forwarded-For`, and so
/// bypass or use up another client's login limits. A whole private range (every Docker bridge
/// of the host) would trust every container, so an entry with a shorter prefix than
/// [`MIN_IPV4_PREFIX_LEN`] (IPv4) or [`MIN_IPV6_PREFIX_LEN`] (IPv6) is refused unless
/// `auth.allowBroadTrustedProxies` says it is meant (the local stack, whose proxy gets an
/// address from Docker's pools).
fn check_auth(auth: &AuthConfig) -> anyhow::Result<()> {
    if auth.admin_emails_present {
        bail!(
            "auth.adminEmails was removed: capabilities are set on the admin page or by SQL; \
             delete the key from the config"
        );
    }
    if !auth.allow_broad_trusted_proxies {
        for (index, network) in auth.trusted_proxies.iter().enumerate() {
            let too_broad = match network {
                ipnet::IpNet::V4(network) => network.prefix_len() < MIN_IPV4_PREFIX_LEN,
                ipnet::IpNet::V6(network) => network.prefix_len() < MIN_IPV6_PREFIX_LEN,
            };
            if too_broad {
                bail!(
                    "auth.trustedProxies entry {index} is broader than /{MIN_IPV4_PREFIX_LEN} \
                     (IPv4) or /{MIN_IPV6_PREFIX_LEN} (IPv6): name the reverse proxy's own \
                     network, or set auth.allowBroadTrustedProxies: true for a local stack"
                );
            }
        }
    }
    Ok(())
}

/// One IPv6 site may use its whole passkey allowance without taking every member's passkey
/// logins: the server's cap must be above what a site alone can start.
fn check_limits(limits: &RateLimitConfig) -> anyhow::Result<()> {
    let one_site =
        u64::from(limits.passkey_steps_per_minute.get()) * u64::from(limits.site_factor.get());
    if u64::from(limits.login_ceremonies_per_minute.get()) < one_site {
        bail!(
            "auth.limits.loginCeremoniesPerMinute must be at least passkeyStepsPerMinute × \
             siteFactor ({one_site}): one IPv6 site alone would use up every member's passkey \
             logins"
        );
    }
    Ok(())
}

pub fn replace_variables(mut config_file: String) -> anyhow::Result<String> {
    let first_config: ConfigVariablePrefix = serde_yaml::from_str(&config_file)?;
    for (key, value) in std::env::vars() {
        config_file = config_file.replace(
            format!("{}{}", first_config.variable_prefix, key).as_str(),
            &value,
        );
    }

    Ok(config_file)
}

#[derive(Deserialize, Debug, Serialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ConfigVariablePrefix {
    pub variable_prefix: String,
}

#[derive(Deserialize, Debug, Serialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ServerConfig {
    pub db: DbConfig,
    pub http: HttpConfig,
    /// Absent in production: the template never renders it.
    #[serde(default)]
    pub dev: DevConfig,
    /// The website's origin, e.g. https://queer-augsburg.de.
    pub ui_origin: Url,
    pub services: Vec<Service>,
    pub mail: MailConfig,
    pub auth: AuthConfig,
    // `serviceId`, the `interossea:` block and the old `dev` keys of the Interossea login are
    // still rendered until the cleanup release (a rolled-back image reads the same file);
    // unknown keys are ignored.
}

#[derive(Deserialize, Debug, Serialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Service {
    pub id: String,
    /// With `uiOrigin`, the origins that may send credentialed requests: the origin guard,
    /// CORS and the editor's WebSocket all use this one set (`AuthContext::origin_allowed`).
    #[serde(deserialize_with = "web_origins")]
    pub allowed_origins: Vec<WebOrigin>,
}

/// A list of [`WebOrigin`]s; an entry that is none is refused with its position.
fn web_origins<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<WebOrigin>, D::Error> {
    struct Origins;
    impl<'de> serde::de::Visitor<'de> for Origins {
        type Value = Vec<WebOrigin>;

        fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
            formatter.write_str("a list of origins")
        }

        fn visit_seq<A: serde::de::SeqAccess<'de>>(
            self,
            mut seq: A,
        ) -> Result<Self::Value, A::Error> {
            let mut origins = Vec::new();
            while let Some(text) = seq.next_element::<String>()? {
                let origin = WebOrigin::parse(&text).ok_or_else(|| {
                    serde::de::Error::custom(format!(
                        "entry {} is not an origin as a browser sends it (scheme, host and a \
                         port other than the default, without a trailing slash), like \
                         https://queer-augsburg.de",
                        origins.len()
                    ))
                })?;
                origins.push(origin);
            }
            Ok(origins)
        }
    }
    deserializer.deserialize_seq(Origins)
}

/// An origin as a browser sends it in `Origin`: scheme, host, and a port other than the
/// scheme's default, nothing else, e.g. `https://queer-augsburg.de`. Read as such when the
/// config is read, so an entry no browser can ever send (a trailing slash, a path, upper case,
/// the default port written out) stops the start with its position instead of failing requests.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
#[serde(transparent)]
pub struct WebOrigin(String);

impl WebOrigin {
    /// `None` unless `text` is exactly an http(s) origin's own spelling.
    pub fn parse(text: &str) -> Option<Self> {
        let url = Url::parse(text).ok()?;
        let origin = url.origin().ascii_serialization();
        (matches!(url.scheme(), "http" | "https") && origin == text).then_some(Self(origin))
    }

    /// The origin of a URL whose scheme is http(s), such as the checked `uiOrigin`.
    pub fn of(url: &Url) -> Self {
        Self(url.origin().ascii_serialization())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Deserialize, Debug, Serialize, Eq, PartialEq, Clone)]
#[serde(rename_all = "camelCase")]
pub struct DbConfig {
    pub url: String,
}

/// Only for a server on a developer's machine.
#[derive(Deserialize, Debug, Serialize, Eq, PartialEq, Clone, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct DevConfig {
    /// Routes `POST /api/auth/dev_login/`: a session for any address, without mail.
    pub enabled: bool,
    /// Prints the login mails (with their links) instead of sending them.
    pub log_mail: bool,
}

#[derive(Deserialize, Debug, Serialize, Eq, PartialEq, Clone)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AuthConfig {
    /// Whether the removed key `adminEmails` is there ([`check_auth`] refuses it).
    #[serde(
        default,
        rename = "adminEmails",
        deserialize_with = "present",
        skip_serializing
    )]
    pub admin_emails_present: bool,
    /// Peers whose `X-Forwarded-For` names the client for the rate limits: the reverse proxy.
    pub trusted_proxies: Vec<ipnet::IpNet>,
    /// Allows entries of `trusted_proxies` broader than a /24 or a /64 ([`check_auth`]). The
    /// template sets it for the local stack only.
    #[serde(default)]
    pub allow_broad_trusted_proxies: bool,
    /// The login's rate limits; every key has today's value as its default.
    #[serde(default)]
    pub limits: RateLimitConfig,
    /// Routes the Interossea login's endpoints that web bundles from before the own login
    /// still call (`methods/auth_legacy.rs`) and allows their request header in CORS. Off
    /// unless the config says so: the deployment renders it for the rollback window only, and
    /// the cleanup release after the window removes the key and the routes.
    #[serde(default)]
    pub interossea_legacy_routes: bool,
}

/// The rate limits of the login routes an operator may tune (`auth::rate_limit`). The rules the
/// privacy notice and the mails state (link lifetime and caps, session lifetimes) are not
/// here: they stay in the code, so the text and the behaviour cannot drift apart.
#[derive(Deserialize, Debug, Serialize, Eq, PartialEq, Clone, Copy)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct RateLimitConfig {
    /// Requests for a mailed link, per client and minute.
    pub link_requests_per_minute: NonZeroU32,
    /// Looking at and using a link, together, per client and minute.
    pub link_uses_per_minute: NonZeroU32,
    /// Steps of passkey ceremonies (start and finish, login and registration), per client and
    /// minute.
    pub passkey_steps_per_minute: NonZeroU32,
    /// Each of the three above for a whole IPv6 /48, as a multiple of one client's.
    pub site_factor: NonZeroU32,
    /// Passkey login starts of the whole server per minute.
    pub login_ceremonies_per_minute: NonZeroU32,
    /// Link mails of the whole server per minute…
    pub mails_per_minute: NonZeroU32,
    /// …and per hour.
    pub mails_per_hour: NonZeroU32,
    /// Mails confirming saved member data per hour, per account and per client (an IPv6 /48:
    /// this times `siteFactor`); the data is saved also when the mail is held back.
    pub member_mails_per_hour: NonZeroU32,
}

impl Default for RateLimitConfig {
    fn default() -> Self {
        let above_zero = |value: u32| NonZeroU32::new(value).expect("a default above zero");
        Self {
            link_requests_per_minute: above_zero(10),
            link_uses_per_minute: above_zero(30),
            passkey_steps_per_minute: above_zero(20),
            site_factor: above_zero(3),
            login_ceremonies_per_minute: above_zero(3000),
            mails_per_minute: above_zero(30),
            mails_per_hour: above_zero(200),
            member_mails_per_hour: above_zero(6),
        }
    }
}

/// For a key whose value does not matter, only that it is there.
fn present<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    serde::de::IgnoredAny::deserialize(deserializer)?;
    Ok(true)
}

#[derive(Deserialize, Debug, Serialize, Eq, PartialEq, Clone)]
#[serde(rename_all = "camelCase")]
pub struct HttpConfig {
    pub internal_address: String,
}

#[derive(Deserialize, Debug, Serialize, Eq, PartialEq, Clone)]
#[serde(rename_all = "camelCase")]
pub struct MailConfig {
    pub username: String,
    pub password: String,
    pub smtp_server: String,
    pub from_name: String,
    pub from_address: String,
    pub user_agent: String,
    pub reply_to: String,
    /// How long one mail may take, its wait for a free connection included; a mail that takes
    /// longer is cancelled and counts as failed. 1 to [`MAX_MAIL_TIMEOUT_SECONDS`].
    #[serde(default = "default_mail_timeout_seconds")]
    pub timeout_seconds: u64,
    /// How many mails are sent at the same time at most, each over a connection of its own:
    /// this many of the login's mails, and this many of all others.
    #[serde(default = "default_concurrent_sends")]
    pub concurrent_sends: NonZeroU32,
}

/// The longest `mail.timeoutSeconds`: a notice mail must end well before its claim is taken
/// over (`auth::NOTICE_CLAIM_MS`), or it could go out twice.
pub const MAX_MAIL_TIMEOUT_SECONDS: u64 = 120;

fn default_mail_timeout_seconds() -> u64 {
    30
}

fn default_concurrent_sends() -> NonZeroU32 {
    NonZeroU32::new(4).expect("a default above zero")
}

fn check_mail(mail: &MailConfig) -> anyhow::Result<()> {
    if !(1..=MAX_MAIL_TIMEOUT_SECONDS).contains(&mail.timeout_seconds) {
        bail!("mail.timeoutSeconds must be 1 to {MAX_MAIL_TIMEOUT_SECONDS}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ui_origin_must_be_an_origin() {
        for origin in [
            "https://queer-augsburg.de",
            "https://queer-augsburg.de/",
            "http://localhost:20352",
            "http://web.localhost",
            "http://127.0.0.1:8080",
            "http://[::1]:8080",
        ] {
            assert!(
                check_ui_origin(&Url::parse(origin).unwrap()).is_ok(),
                "{origin}"
            );
        }
        for origin in [
            "https://queer-augsburg.de/web",
            "https://queer-augsburg.de/?m=1",
            "ftp://queer-augsburg.de",
            "mailto:mail@queer-augsburg.de",
            "http://queer-augsburg.de",
            "http://10.0.0.20:20431",
            "http://localhost.evil.example",
        ] {
            assert!(
                check_ui_origin(&Url::parse(origin).unwrap()).is_err(),
                "{origin}"
            );
        }
    }

    /// A rendered file of the shape the template makes; `dev` and `auth` vary per test.
    fn config_text(dev: &str, auth: &str, ui_origin: &str) -> String {
        format!(
            "variablePrefix: \"$\"\n\
             http:\n    internalAddress: \"[::]:80\"\n\
             db:\n    url: postgres://qa_app:x@qa-pg:5432/queer-augsburg\n\
             {dev}\
             mail:\n    username: u\n    password: p\n    smtpServer: s\n    fromName: f\n    \
             fromAddress: a@b.de\n    userAgent: x\n    replyTo: r@b.de\n\
             services:\n    - id: qa\n      allowedOrigins: [https://queer-augsburg.de]\n\
             serviceId: qa\n\
             interossea:\n    url: http://x\n    assertionValiditySeconds: 600\n\
             {auth}\
             uiOrigin: {ui_origin}\n"
        )
    }

    const PRODUCTION_DEV: &str =
        "dev:\n    insecureSkipInterossea: false\n    importOldMeetings: false\n";
    const AUTH: &str = "auth:\n    trustedProxies: []\n";

    #[test]
    fn the_rendered_production_file_reads_with_dev_off() {
        let auth = "auth:\n    \
                    trustedProxies: [192.168.160.27/32, \"fd4d:6169:6c63:6f78::/64\"]\n";
        let config = parse_config(&config_text(
            PRODUCTION_DEV,
            auth,
            "https://queer-augsburg.de",
        ))
        .unwrap();
        assert_eq!(config.dev, DevConfig::default());
        assert!(!config.auth.admin_emails_present);
        assert_eq!(config.auth.trusted_proxies.len(), 2);
        let without_dev = config_text("", AUTH, "https://queer-augsburg.de");
        assert!(!parse_config(&without_dev).unwrap().dev.enabled);
    }

    #[test]
    fn the_auth_block_is_required() {
        let error = parse_config(&config_text("", "", "https://queer-augsburg.de")).unwrap_err();
        assert!(error.to_string().contains("auth"), "{error}");
    }

    /// A stale config with the removed key fails the start loudly, whatever its value, and
    /// the message names no address.
    #[test]
    fn the_removed_admin_emails_key_is_refused() {
        for list in ["[]", "[mail@queer-augsburg.de]", "null", "nonsense"] {
            let auth = format!("auth:\n    adminEmails: {list}\n    trustedProxies: []\n");
            let error = parse_config(&config_text("", &auth, "https://queer-augsburg.de"))
                .unwrap_err()
                .to_string();
            assert_eq!(
                error,
                "auth.adminEmails was removed: capabilities are set on the admin page or by \
                 SQL; delete the key from the config",
                "{list}"
            );
        }
        assert!(parse_config(&config_text("", AUTH, "https://queer-augsburg.de")).is_ok());
    }

    /// A trusted proxy broader than a /24 or a /64 is refused, naming the entry's position
    /// and not its value, unless the config allows it (the local stack); at most that wide
    /// passes either way.
    #[test]
    fn broad_trusted_proxies_need_their_own_switch() {
        for (proxies, broad) in [
            ("[192.168.160.27/32]", false),
            ("[192.168.160.0/24]", false),
            ("[\"fd4d:6169:6c63:6f78::/64\"]", false),
            ("[\"2001:db8::1/128\"]", false),
            ("[192.168.160.27/32, 172.16.0.0/12]", true),
            ("[192.168.0.0/23]", true),
            ("[\"fd00::/8\"]", true),
            ("[\"fd4d:6169:6c63:6f78::/63\"]", true),
            ("[0.0.0.0/0]", true),
            ("[\"::/0\"]", true),
        ] {
            let narrow = format!("auth:\n    trustedProxies: {proxies}\n");
            let result = parse_config(&config_text("", &narrow, "https://queer-augsburg.de"));
            if broad {
                let error = result.unwrap_err().to_string();
                let index = if proxies.contains(',') { 1 } else { 0 };
                assert!(
                    error.starts_with(&format!(
                        "auth.trustedProxies entry {index} is broader than /24 (IPv4) or /64 \
                         (IPv6)"
                    )),
                    "{proxies}: {error}"
                );
                for part in proxies.trim_matches(['[', ']']).split(", ") {
                    let value = part.trim_matches('"');
                    assert!(!error.contains(value), "{proxies}: {error}");
                }
            } else {
                assert!(result.is_ok(), "{proxies}");
            }
            for allowed in ["true", "false"] {
                let auth = format!(
                    "auth:\n    trustedProxies: {proxies}\n    allowBroadTrustedProxies: \
                     {allowed}\n"
                );
                let config = parse_config(&config_text("", &auth, "https://queer-augsburg.de"));
                assert_eq!(
                    config.is_ok(),
                    allowed == "true" || !broad,
                    "{proxies} {allowed}"
                );
            }
        }
        let config = parse_config(&config_text("", AUTH, "https://queer-augsburg.de")).unwrap();
        assert!(!config.auth.allow_broad_trusted_proxies);
    }

    /// An allowed origin is read as the exact spelling a browser sends in `Origin`; anything
    /// else stops the start, naming the entry's position.
    #[test]
    fn allowed_origins_are_origins_as_browsers_send_them() {
        let with = |origins: &str| {
            parse_config(&config_text("", AUTH, "https://queer-augsburg.de").replace(
                "allowedOrigins: [https://queer-augsburg.de]",
                &format!("allowedOrigins: [https://queer-augsburg.de, {origins}]"),
            ))
        };
        for good in [
            "https://other.example",
            "http://localhost:20432",
            "https://other.example:8443",
            "\"http://[::1]:20432\"",
        ] {
            let config = with(good).unwrap();
            assert_eq!(
                config.services[0].allowed_origins[1].as_str(),
                good.trim_matches('"'),
                "{good}"
            );
        }
        for bad in [
            "https://other.example/",
            "https://Other.example",
            "https://other.example:443",
            "http://other.example:80",
            "https://other.example/web",
            "https://other.example?x=1",
            "https://user@other.example",
            "other.example",
            "ftp://other.example",
            "\"null\"",
        ] {
            let error = with(bad).unwrap_err().to_string();
            assert!(
                error.starts_with(
                    "services[0].allowedOrigins: entry 1 is not an origin as a browser sends it"
                ),
                "{bad}: {error}"
            );
            let value = bad.trim_matches('"');
            assert!(!error.contains(value), "{bad}: {error}");
        }
        assert_eq!(
            WebOrigin::of(&Url::parse("https://queer-augsburg.de/").unwrap()).as_str(),
            "https://queer-augsburg.de"
        );
    }

    /// `auth.limits` has today's values for every key it leaves out, refuses a zero, an
    /// unknown key and a server cap one IPv6 site could use up alone.
    #[test]
    fn the_rate_limits_are_tunable_and_checked() {
        let limits = |block: &str| {
            parse_config(&config_text(
                "",
                &format!("auth:\n    trustedProxies: []\n    limits: {block}\n"),
                "https://queer-augsburg.de",
            ))
        };
        let config = parse_config(&config_text("", AUTH, "https://queer-augsburg.de")).unwrap();
        assert_eq!(config.auth.limits, RateLimitConfig::default());
        let config = limits("{linkRequestsPerMinute: 5, mailsPerHour: 50}").unwrap();
        assert_eq!(config.auth.limits.link_requests_per_minute.get(), 5);
        assert_eq!(config.auth.limits.mails_per_hour.get(), 50);
        assert_eq!(
            config.auth.limits.mails_per_minute,
            RateLimitConfig::default().mails_per_minute
        );
        for (block, starts) in [
            (
                "{linkRequestsPerMinute: 0}",
                "auth.limits.linkRequestsPerMinute",
            ),
            (
                "{mailsPerDay: 3}",
                "auth.limits: unknown field `mailsPerDay`",
            ),
            ("{siteFactor: -1}", "auth.limits.siteFactor"),
            (
                "{passkeyStepsPerMinute: 100, siteFactor: 4, loginCeremoniesPerMinute: 399}",
                "auth.limits.loginCeremoniesPerMinute must be at least",
            ),
        ] {
            let error = limits(block).unwrap_err().to_string();
            assert!(error.starts_with(starts), "{block}: {error}");
        }
        assert!(limits(
            "{passkeyStepsPerMinute: 100, siteFactor: 4, loginCeremoniesPerMinute: 400}"
        )
        .is_ok());
    }

    /// A key the auth block does not know stops the start instead of being ignored: a typo
    /// would otherwise leave a setting at its default unnoticed.
    #[test]
    fn an_unknown_auth_key_is_refused() {
        let auth = "auth:\n    trustedProxies: []\n    trustedProxy: [10.0.0.1/32]\n";
        let error = parse_config(&config_text("", auth, "https://queer-augsburg.de"))
            .unwrap_err()
            .to_string();
        assert!(error.contains("unknown field `trustedProxy`"), "{error}");
    }

    /// The Interossea login's leftover routes exist only while the config asks for them.
    #[test]
    fn the_legacy_routes_are_off_unless_the_config_has_them() {
        let config = parse_config(&config_text("", AUTH, "https://queer-augsburg.de")).unwrap();
        assert!(!config.auth.interossea_legacy_routes);
        let auth = "auth:\n    trustedProxies: []\n    interosseaLegacyRoutes: true\n";
        let config = parse_config(&config_text("", auth, "https://queer-augsburg.de")).unwrap();
        assert!(config.auth.interossea_legacy_routes);
    }

    #[test]
    fn a_trusted_proxy_must_be_a_network() {
        let auth = "auth:\n    trustedProxies: [traefik]\n";
        assert!(parse_config(&config_text("", auth, "https://queer-augsburg.de")).is_err());
    }

    /// The mail transport's timeout and concurrency: defaults when absent, the timeout bounded
    /// so that a notice mail always ends before its claim is taken over.
    #[test]
    fn the_mail_timeout_and_concurrency_are_tunable_and_checked() {
        let base = config_text(PRODUCTION_DEV, AUTH, "https://queer-augsburg.de");
        let config = parse_config(&base).unwrap();
        assert_eq!(config.mail.timeout_seconds, 30);
        assert_eq!(config.mail.concurrent_sends.get(), 4);
        let with = |keys: &str| {
            parse_config(&base.replace(
                "    replyTo: r@b.de\n",
                &format!("    replyTo: r@b.de\n{keys}"),
            ))
        };
        let config = with("    timeoutSeconds: 120\n    concurrentSends: 1\n").unwrap();
        assert_eq!(config.mail.timeout_seconds, MAX_MAIL_TIMEOUT_SECONDS);
        assert_eq!(config.mail.concurrent_sends.get(), 1);
        for (keys, error) in [
            (
                "    timeoutSeconds: 121\n",
                "mail.timeoutSeconds must be 1 to 120",
            ),
            (
                "    timeoutSeconds: 0\n",
                "mail.timeoutSeconds must be 1 to 120",
            ),
            ("    concurrentSends: 0\n", "nonzero"),
        ] {
            let message = with(keys).unwrap_err().to_string();
            assert!(message.contains(error), "{keys}: {message}");
        }
    }

    #[test]
    fn the_mail_log_needs_dev_enabled() {
        let dev = "dev:\n    logMail: true\n";
        let error = parse_config(&config_text(dev, AUTH, "http://localhost:1")).unwrap_err();
        assert!(error
            .to_string()
            .starts_with("dev.logMail needs dev.enabled"));
        let dev = "dev:\n    enabled: true\n    logMail: true\n";
        let text = config_text(dev, AUTH, "http://localhost:1").replace(
            "internalAddress: \"[::]:80\"",
            "internalAddress: \"[::1]:1\"",
        );
        let config = parse_config(&text).unwrap();
        assert_eq!(
            config.dev,
            DevConfig {
                enabled: true,
                log_mail: true
            }
        );
    }

    #[test]
    fn the_dev_login_is_refused_off_this_machine() {
        let dev = "dev:\n    enabled: true\n";
        for origin in [
            "https://queer-augsburg.de",
            "https://qa-auth-web.dev.vindelicum.eu",
            "https://localhost.evil.example",
        ] {
            let error = parse_config(&config_text(dev, AUTH, origin))
                .unwrap_err()
                .to_string();
            assert!(
                error.starts_with("dev.enabled needs a uiOrigin on this machine"),
                "{origin}: {error}"
            );
        }
        // config_text listens on [::]:80, every address of the host.
        let error = parse_config(&config_text(dev, AUTH, "http://localhost:1"))
            .unwrap_err()
            .to_string();
        assert!(
            error.starts_with("dev.enabled needs http.internalAddress on a loopback address"),
            "{error}"
        );
        for (listen, allowed) in [
            ("[::1]:20431", true),
            ("127.0.0.1:20431", true),
            ("0.0.0.0:80", false),
            ("10.0.0.20:20431", false),
            ("localhost:20431", false),
        ] {
            let text = config_text(dev, AUTH, "http://localhost:1").replace(
                "internalAddress: \"[::]:80\"",
                &format!("internalAddress: \"{listen}\""),
            );
            assert_eq!(parse_config(&text).is_ok(), allowed, "{listen}");
        }
        // Off, nothing is checked: production listens on [::]:80.
        let off = "dev:\n    enabled: false\n";
        assert!(parse_config(&config_text(off, AUTH, "https://queer-augsburg.de")).is_ok());
    }

    #[test]
    fn plain_http_is_refused_off_this_machine() {
        let error = parse_config(&config_text("", AUTH, "http://queer-augsburg.de"))
            .unwrap_err()
            .to_string();
        assert!(error.starts_with("uiOrigin may be http:// only"), "{error}");
    }

    #[test]
    fn the_dev_example_reads_with_the_dev_login_on() {
        let text = include_str!("../dev/config.example.yml")
            .replace("$QA_SERVER_PORT", "20431")
            .replace("$QA_PG_PORT", "20430")
            .replace("$QA_WEB_PORT", "20432");
        let config = parse_config(&text).unwrap();
        assert_eq!(
            config.dev,
            DevConfig {
                enabled: true,
                log_mail: true
            }
        );
        assert_eq!(config.ui_origin.as_str(), "http://localhost:20432/");
        assert_eq!(config.http.internal_address, "[::1]:20431");
        assert!(!config.auth.admin_emails_present);
    }
}
