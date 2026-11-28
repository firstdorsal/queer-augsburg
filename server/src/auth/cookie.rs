//! The session cookie `__Host-qa_session`. Host-only on the API's host, `HttpOnly`,
//! `SameSite=Lax` (the website and the API are one site), `Secure` unless the website itself is
//! plain HTTP on this machine, which `config::check_ui_origin` allows for loopback hosts only.
//!
//! The `__Host-` prefix is what keeps sibling hosts out. `mm.`, `accounts.` … are the same
//! site, and any of them could set `qa_session=…; Domain=queer-augsburg.de`, which the browser
//! would send to the API next to (or instead of) the real one: a member logged into the
//! attacker's account, or logged out at will (cookie tossing). Browsers refuse a `__Host-`
//! cookie with a `Domain`, without `Secure` or with another path, so only the API host itself
//! can set it, and the server reads no other name. Without `Secure` the prefix is impossible,
//! so a loopback development server uses the plain name.

use super::tokens::parse_token;
use super::SESSION_ABSOLUTE_MS;
use axum::http::{header, HeaderMap, HeaderValue};
use axum::response::Response;
use cookie::{time::Duration, Cookie, SameSite};

/// The name over HTTPS, i.e. everywhere but a loopback development server.
pub const SECURE_SESSION_COOKIE: &str = "__Host-qa_session";
/// The name on a loopback development server over plain HTTP.
pub const LOOPBACK_SESSION_COOKIE: &str = "qa_session";

/// The cookie's name: with `Secure` the `__Host-` one.
pub fn session_cookie_name(secure: bool) -> &'static str {
    if secure {
        SECURE_SESSION_COOKIE
    } else {
        LOOPBACK_SESSION_COOKIE
    }
}

/// Sets the cookie for its whole possible life (the absolute expiry); the database decides
/// earlier ends. `Err` for a value a header cannot carry, which no token of
/// `tokens::new_token` is.
pub fn session_cookie(
    value: &str,
    secure: bool,
) -> Result<HeaderValue, header::InvalidHeaderValue> {
    HeaderValue::try_from(build(
        value,
        secure,
        Duration::milliseconds(SESSION_ABSOLUTE_MS),
    ))
}

/// Removes the cookie: the same attributes, no value, `Max-Age=0`. Spelled out, so it is a
/// header value without a fallible conversion; a test compares both to what [`build`] makes.
pub fn clearing_cookie(secure: bool) -> HeaderValue {
    const SECURE: HeaderValue = HeaderValue::from_static(
        "__Host-qa_session=; HttpOnly; SameSite=Lax; Secure; Path=/; Max-Age=0",
    );
    const LOOPBACK: HeaderValue =
        HeaderValue::from_static("qa_session=; HttpOnly; SameSite=Lax; Path=/; Max-Age=0");
    if secure {
        SECURE
    } else {
        LOOPBACK
    }
}

/// `response` with `cookie` set: the one place an answer sets the session cookie.
pub fn with_cookie(mut response: Response, cookie: HeaderValue) -> Response {
    response.headers_mut().append(header::SET_COOKIE, cookie);
    response
}

fn build(value: &str, secure: bool, max_age: Duration) -> String {
    Cookie::build((session_cookie_name(secure), value))
        .path("/")
        .http_only(true)
        .secure(secure)
        .same_site(SameSite::Lax)
        .max_age(max_age)
        .build()
        .to_string()
}

/// The hash to look up for the request's session cookie, if it has one that can be a token.
/// `secure` is `AuthContext::secure_cookie`: over HTTPS only `__Host-qa_session` is read, so a
/// `qa_session` set for the whole domain by a sibling host is ignored.
pub fn session_token_hash(headers: &HeaderMap, secure: bool) -> Option<[u8; 32]> {
    parse_token(std::str::from_utf8(session_cookie_value(headers, secure)?).ok()?)
}

/// Whether the request came with a session cookie at all, live or not: an answer saying
/// "not logged in" then also removes it.
pub fn has_session_cookie(headers: &HeaderMap, secure: bool) -> bool {
    session_cookie_value(headers, secure).is_some()
}

/// The raw value of the first cookie whose name is byte for byte the session cookie's.
///
/// Not a cookie jar: `axum_extra`'s `CookieJar` percent-decodes every name (cookie's
/// `percent-encode` feature) and keeps the last cookie of a name. A sibling host can set
/// `%5F_Host-qa_session=…; Domain=queer-augsburg.de`: the browser checks the `__Host-` prefix
/// on the raw name, so that one is no prefixed cookie and its `Domain` is accepted, and a jar
/// would read it as `__Host-qa_session`, after (so instead of) the real one. Nothing is
/// decoded here, so only the name the API host itself set matches. A jar also drops the whole
/// header when any cookie in it is not visible ASCII (`HeaderValue::to_str`), so one tossed
/// UTF-8 cookie would log every request out; here such a pair is skipped on its own. Pairs
/// are split as RFC 6265 §5.2 does (`;`, then the first `=`, whitespace trimmed). Only the API
/// host can set the exact name, so two of them do not happen in a browser; the first is taken.
fn session_cookie_value(headers: &HeaderMap, secure: bool) -> Option<&[u8]> {
    let name = session_cookie_name(secure).as_bytes();
    headers
        .get_all(header::COOKIE)
        .iter()
        .flat_map(|line| line.as_bytes().split(|byte| *byte == b';'))
        .find_map(|pair| {
            let at = pair.iter().position(|byte| *byte == b'=')?;
            (pair[..at].trim_ascii() == name).then(|| pair[at + 1..].trim_ascii())
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::tokens::new_token;

    fn text(cookie: HeaderValue) -> String {
        cookie.to_str().unwrap().to_string()
    }

    fn set(value: &str, secure: bool) -> String {
        text(session_cookie(value, secure).unwrap())
    }

    fn cleared(secure: bool) -> String {
        text(clearing_cookie(secure))
    }

    fn attributes(cookie: &str) -> Vec<String> {
        let mut parts: Vec<String> = cookie.split("; ").map(str::to_string).collect();
        parts.sort();
        parts
    }

    #[test]
    fn over_https_the_cookie_is_secure() {
        assert_eq!(
            attributes(&set("abc", true)),
            [
                "HttpOnly",
                "Max-Age=7776000",
                "Path=/",
                "SameSite=Lax",
                "Secure",
                "__Host-qa_session=abc"
            ]
        );
        assert!(set("abc", true).starts_with("__Host-qa_session=abc; "));
        assert_eq!(
            attributes(&cleared(true)),
            [
                "HttpOnly",
                "Max-Age=0",
                "Path=/",
                "SameSite=Lax",
                "Secure",
                "__Host-qa_session="
            ]
        );
    }

    #[test]
    fn over_loopback_http_it_is_not() {
        assert_eq!(
            attributes(&set("abc", false)),
            [
                "HttpOnly",
                "Max-Age=7776000",
                "Path=/",
                "SameSite=Lax",
                "qa_session=abc"
            ]
        );
        assert!(!cleared(false).contains("Secure"));
        assert!(cleared(false).starts_with("qa_session=; "));
    }

    /// What a browser requires of a `__Host-` cookie (RFC 6265bis "The __Host- Prefix"):
    /// `Secure`, `Path=/`, no `Domain`. Without them it would drop the cookie.
    #[test]
    fn over_https_it_is_a_host_prefixed_cookie_a_browser_keeps() {
        for cookie in [set("abc", true), cleared(true)] {
            let parsed = Cookie::parse(cookie.as_str()).unwrap();
            assert!(parsed.name().starts_with("__Host-"), "{cookie}");
            assert_eq!(parsed.secure(), Some(true), "{cookie}");
            assert_eq!(parsed.path(), Some("/"), "{cookie}");
            assert_eq!(parsed.domain(), None, "{cookie}");
        }
        assert_eq!(session_cookie_name(true), "__Host-qa_session");
        assert_eq!(session_cookie_name(false), "qa_session");
    }

    #[test]
    fn no_domain_so_the_cookie_stays_on_the_api_host() {
        assert!(!set("abc", true).to_lowercase().contains("domain"));
    }

    /// The spelled-out removal is what the cookie builder makes of an empty value with
    /// `Max-Age=0`.
    #[test]
    fn the_removal_is_the_built_cookie() {
        for secure in [true, false] {
            assert_eq!(
                cleared(secure),
                build("", secure, Duration::ZERO),
                "{secure}"
            );
        }
    }

    /// A value no token has, which a header cannot carry, is an error, not a panic.
    #[test]
    fn a_value_a_header_cannot_carry_is_refused() {
        assert!(session_cookie("a\nb", true).is_err());
        assert!(session_cookie(&crate::auth::tokens::new_token().value, true).is_ok());
    }

    fn cookies(lines: &[&str]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for line in lines {
            headers.append(header::COOKIE, HeaderValue::from_str(line).unwrap());
        }
        headers
    }

    #[test]
    fn over_https_only_the_host_prefixed_cookie_counts() {
        let own = new_token();
        let tossed = new_token();
        // A sibling host's `qa_session` for the whole domain, before or after the real one,
        // in one header or in two.
        for headers in [
            cookies(&[&format!(
                "qa_session={}; __Host-qa_session={}",
                tossed.value, own.value
            )]),
            cookies(&[&format!(
                "__Host-qa_session={}; qa_session={}",
                own.value, tossed.value
            )]),
            cookies(&[
                &format!("__Host-qa_session={}", own.value),
                &format!("qa_session={}", tossed.value),
            ]),
        ] {
            assert_eq!(session_token_hash(&headers, true), Some(own.hash));
            assert!(has_session_cookie(&headers, true));
        }
        let only_tossed = cookies(&[&format!("qa_session={}", tossed.value)]);
        assert_eq!(session_token_hash(&only_tossed, true), None);
        assert!(!has_session_cookie(&only_tossed, true));
    }

    /// Names that a cookie jar decodes or a careless compare folds into the session cookie's. A sibling host can set every one of them for the whole domain, since
    /// the browser checks the `__Host-` prefix on the raw name.
    const LOOKALIKES: [&str; 5] = [
        "%5F_Host-qa_session",
        "%5F%5FHost-qa_session",
        "__Host-qa%5Fsession",
        "__host-qa_session",
        "__Host-qa_session%00",
    ];

    #[test]
    fn a_name_that_only_decodes_or_folds_to_the_session_cookie_never_counts() {
        let own = new_token();
        let tossed = new_token();
        for lookalike in LOOKALIKES {
            for headers in [
                cookies(&[&format!(
                    "__Host-qa_session={}; {lookalike}={}",
                    own.value, tossed.value
                )]),
                cookies(&[&format!(
                    "{lookalike}={}; __Host-qa_session={}",
                    tossed.value, own.value
                )]),
                cookies(&[
                    &format!("__Host-qa_session={}", own.value),
                    &format!("{lookalike}={}", tossed.value),
                ]),
            ] {
                assert_eq!(
                    session_token_hash(&headers, true),
                    Some(own.hash),
                    "{lookalike}"
                );
            }
            let alone = cookies(&[&format!("{lookalike}={}", tossed.value)]);
            assert_eq!(session_token_hash(&alone, true), None, "{lookalike}");
            assert!(!has_session_cookie(&alone, true), "{lookalike}");
        }
        // The loopback name has its lookalikes too.
        for lookalike in ["qa%5Fsession", "QA_session", "%71a_session"] {
            let headers = cookies(&[&format!(
                "qa_session={}; {lookalike}={}",
                own.value, tossed.value
            )]);
            assert_eq!(session_token_hash(&headers, false), Some(own.hash));
            let alone = cookies(&[&format!("{lookalike}={}", tossed.value)]);
            assert!(!has_session_cookie(&alone, false), "{lookalike}");
        }
    }

    #[test]
    fn a_cookie_that_is_not_ascii_does_not_hide_the_session() {
        let own = new_token();
        let utf8 = HeaderValue::from_bytes(
            format!("tossed=Grüße; __Host-qa_session={}; x=ä", own.value).as_bytes(),
        )
        .unwrap();
        assert!(utf8.to_str().is_err(), "the header is not visible ASCII");
        let mut headers = HeaderMap::new();
        headers.append(header::COOKIE, utf8);
        assert_eq!(session_token_hash(&headers, true), Some(own.hash));
        // In a header of its own, too.
        let mut headers = cookies(&[&format!("__Host-qa_session={}", own.value)]);
        headers.append(
            header::COOKIE,
            HeaderValue::from_bytes(b"tossed=\xff\xfe").unwrap(),
        );
        assert_eq!(session_token_hash(&headers, true), Some(own.hash));
        // A session cookie whose own value is not ASCII is there (and will be removed), but
        // is no token.
        let mut headers = HeaderMap::new();
        headers.append(
            header::COOKIE,
            HeaderValue::from_bytes("__Host-qa_session=Grüße".as_bytes()).unwrap(),
        );
        assert_eq!(session_token_hash(&headers, true), None);
        assert!(has_session_cookie(&headers, true));
    }

    #[test]
    fn pairs_are_split_as_browsers_send_them() {
        let own = new_token();
        for line in [
            format!("__Host-qa_session={}", own.value),
            format!("  __Host-qa_session = {} ;", own.value),
            format!("a=b;__Host-qa_session={};c", own.value),
            format!("novalue; =x; __Host-qa_session={}", own.value),
        ] {
            assert_eq!(
                session_token_hash(&cookies(&[&line]), true),
                Some(own.hash),
                "{line}"
            );
        }
        // The first of two is taken; only the API host can set the name.
        let second = new_token();
        let two = cookies(&[&format!(
            "__Host-qa_session={}; __Host-qa_session={}",
            own.value, second.value
        )]);
        assert_eq!(session_token_hash(&two, true), Some(own.hash));
        // A value in quotes is no token, and a name without `=` is no cookie.
        let quoted = cookies(&[&format!("__Host-qa_session=\"{}\"", own.value)]);
        assert_eq!(session_token_hash(&quoted, true), None);
        assert!(!has_session_cookie(&cookies(&["__Host-qa_session"]), true));
    }

    #[test]
    fn on_loopback_http_the_plain_name_counts() {
        let own = new_token();
        let headers = cookies(&[&format!("qa_session={}", own.value)]);
        assert_eq!(session_token_hash(&headers, false), Some(own.hash));
        let prefixed = cookies(&[&format!("__Host-qa_session={}", own.value)]);
        assert_eq!(session_token_hash(&prefixed, false), None);
        assert!(!has_session_cookie(&cookies(&[]), false));
    }
}
