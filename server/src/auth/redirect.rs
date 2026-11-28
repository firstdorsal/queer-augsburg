//! Where a login sends the member afterwards. Only paths of the website itself, so a link or
//! a passkey login can never be turned into a redirect to another site. The rules are shared
//! with the web (`web/src/auth.ts`) through `redirect_cases.json`.

use url::Url;

/// Where a login goes when the request names nothing.
pub const DEFAULT_REDIRECT: &str = "/ich";
pub const MAX_REDIRECT_BYTES: usize = 512;

/// Any origin does as the base a path is resolved against: only whether the result stays on
/// it and which path it has count.
const BASE: &str = "https://website.invalid/";

/// A path of the website: one leading `/` (two would be another host), at most
/// [`MAX_REDIRECT_BYTES`], no `\` (browsers read it as `/`), no control characters (browsers
/// drop tabs and line breaks, so `/\t/host` would become `//host`), and not the login pages
/// themselves (a loop). The path is resolved as a browser resolves it (`Url::join`): it must
/// stay on the website's origin, and its dot segments and percent escapes must not lead to a
/// login page (`/./login`, `/ich/../login`, `/%6Cogin`, which browsers normalise to `/login`).
pub fn valid_redirect(path: &str) -> bool {
    let plain = path.starts_with('/')
        && !path.starts_with("//")
        && path.len() <= MAX_REDIRECT_BYTES
        && !path.contains('\\')
        && !path.chars().any(char::is_control);
    if !plain {
        return false;
    }
    let base = Url::parse(BASE).expect("the base is a URL");
    let Ok(target) = base.join(path) else {
        return false;
    };
    target.origin() == base.origin() && !is_login_page(&percent_decoded(target.path()))
}

fn is_login_page(path: &str) -> bool {
    path.strip_prefix("/login")
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// Every `%XX` of `path` as its byte; anything else as it is.
fn percent_decoded(path: &str) -> String {
    let bytes = path.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let escaped = (bytes[at] == b'%')
            .then(|| bytes.get(at + 1..at + 3))
            .flatten()
            .and_then(|hex| std::str::from_utf8(hex).ok())
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        match escaped {
            Some(byte) => {
                decoded.push(byte);
                at += 3;
            }
            None => {
                decoded.push(bytes[at]);
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(serde::Deserialize)]
    struct Cases {
        default: String,
        max_bytes: usize,
        cases: Vec<Case>,
    }

    #[derive(serde::Deserialize)]
    struct Case {
        name: String,
        value: String,
        valid: bool,
    }

    #[test]
    fn every_shared_case() {
        let cases: Cases = serde_json::from_str(include_str!("../redirect_cases.json")).unwrap();
        assert_eq!(cases.default, DEFAULT_REDIRECT);
        assert_eq!(cases.max_bytes, MAX_REDIRECT_BYTES);
        assert!(valid_redirect(&cases.default));
        for case in &cases.cases {
            assert_eq!(valid_redirect(&case.value), case.valid, "{}", case.name);
        }
        let lengths: Vec<usize> = cases
            .cases
            .iter()
            .filter(|case| case.name.ends_with(" bytes"))
            .map(|case| case.value.len())
            .collect();
        assert_eq!(lengths, [MAX_REDIRECT_BYTES, MAX_REDIRECT_BYTES + 1]);
    }

    #[test]
    fn escapes_are_decoded_for_the_login_check_only() {
        assert_eq!(percent_decoded("/%6Cogin"), "/login");
        assert_eq!(percent_decoded("/%6cogin%2Fverify"), "/login/verify");
        assert_eq!(percent_decoded("/a%zz%4"), "/a%zz%4");
        assert_eq!(percent_decoded("/%C3%BCber"), "/über");
    }
}
