//! The codes of an Authenticator-App: TOTP (RFC 6238) as code apps expect it, which is
//! HMAC-SHA-1, six digits and a step of 30 seconds, and the code of the step before or after
//! the current one is taken too, since a phone's clock is rarely exact.
//!
//! The secret is 20 random bytes that the app and the server share. It is stored as it is
//! (`totp_secrets.secret`), not encrypted with a further key: such a key would protect against
//! a reader of a copy of the database who also holds the member's mailbox, but not the copies
//! that hold the server's secrets next to the database, and losing it would void every
//! Authenticator-App.
//!
//! Nothing here reads a clock or the database: "now" is a parameter, in milliseconds like the
//! rest of the login, and the step of the last accepted code is the caller's to store.

use super::SITE_NAME;
use constant_time_eq::constant_time_eq;
use rand::RngCore;
use std::fmt;
use totp_rs::{Algorithm, Builder, TotpError};

/// HMAC-SHA-1, the algorithm code apps expect: some compute it whatever the setup asks for.
const ALGORITHM: Algorithm = Algorithm::SHA1;
/// The digits of a code.
pub const DIGITS: u8 = 6;
/// A code's step, in seconds: the step of a moment is its Unix time divided by this.
pub const STEP_SECONDS: u64 = 30;
/// How many steps before and after the current one a code may be of.
pub const SKEW_STEPS: u16 = 1;
/// The bytes of a secret: the 160 bits RFC 4226 recommends, the length of a SHA-1 hash.
pub const SECRET_BYTES: usize = 20;

/// The secret of an Authenticator-App. It prints as nothing but its name, so a log line or
/// an error that formats a value holding one shows none of its bytes.
pub struct Secret([u8; SECRET_BYTES]);

impl Secret {
    /// The secret as `totp_secrets.secret` holds it; `None` unless it is [`SECRET_BYTES`]
    /// long.
    pub fn from_stored(bytes: &[u8]) -> Option<Self> {
        bytes.try_into().ok().map(Self)
    }

    /// The bytes, for storing.
    pub fn as_bytes(&self) -> &[u8; SECRET_BYTES] {
        &self.0
    }

    /// The secret as a member types it into an app that cannot read the QR code: base32
    /// (RFC 4648) without padding, as [`otpauth_url`] carries it.
    pub fn base32(&self) -> String {
        totp_rs::Secret::from(self.0).to_base32()
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(…)")
    }
}

/// A new secret: 20 bytes from `rand::thread_rng()`, a CSPRNG seeded by the operating system.
pub fn new_secret() -> Secret {
    let mut secret = [0u8; SECRET_BYTES];
    rand::thread_rng().fill_bytes(&mut secret);
    Secret(secret)
}

/// A code as an app shows it: exactly [`DIGITS`] ASCII digits, which only [`parse_code`]
/// makes. Whether it is the right one is [`verify`]'s to say. It prints as nothing but its
/// name.
pub struct Code([u8; DIGITS as usize]);

impl fmt::Debug for Code {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Code(…)")
    }
}

/// The code a member typed: whitespace is ignored (apps show "123 456"), and anything else
/// but exactly [`DIGITS`] ASCII digits is no code. Whitespace is what `char::is_whitespace`
/// calls so, which a zero-width character is not.
pub fn parse_code(raw: &str) -> Option<Code> {
    let mut digits = [0u8; DIGITS as usize];
    let mut count = 0;
    for character in raw.chars().filter(|character| !character.is_whitespace()) {
        if count == digits.len() {
            return None;
        }
        digits[count] = u8::try_from(character).ok().filter(u8::is_ascii_digit)?;
        count += 1;
    }
    (count == digits.len()).then_some(Code(digits))
}

/// The TOTP of `secret` with this module's algorithm, digits, step and skew, none left to the
/// crate's defaults.
fn builder(secret: &Secret) -> Builder {
    Builder::new()
        .with_algorithm(ALGORITHM)
        .with_digits(DIGITS)
        .with_step_duration(STEP_SECONDS)
        .with_skew(SKEW_STEPS)
        .with_secret(secret.0)
}

/// The steps a code may be of at `now_ms`, lowest first, each with its code: the current one
/// and [`SKEW_STEPS`] on either side (none before step 0). Empty for a time before 1970.
fn candidates(secret: &Secret, now_ms: i64) -> Vec<(i64, String)> {
    let Ok(now_seconds) = u64::try_from(now_ms.div_euclid(1000)) else {
        return Vec::new();
    };
    let totp = builder(secret)
        .build()
        .expect("six digits, a 30 second step and a 20 byte secret are within RFC 6238");
    let current = now_seconds / totp.step();
    let skew = u64::from(totp.skew());
    (current.saturating_sub(skew)..=current + skew)
        .map(|step| {
            let code = totp.generate(step * totp.step()).to_string();
            let step = i64::try_from(step).expect("a step of an i64 time fits in i64");
            (step, code)
        })
        .collect()
}

/// The last of `candidates` whose code is `code` by `same`. `same` is asked about every
/// candidate, also after one matched, so with a comparison that takes the same time whatever
/// it compares, how long this takes says nothing about which candidate matched or how close
/// a wrong code was.
fn matching_step(
    candidates: &[(i64, String)],
    code: &Code,
    mut same: impl FnMut(&[u8], &[u8]) -> bool,
) -> Option<i64> {
    let mut matched = None;
    for (step, candidate) in candidates {
        if same(candidate.as_bytes(), &code.0) {
            matched = Some(*step);
        }
    }
    matched
}

/// The step of `code` if it is the secret's code at `now_ms`, give or take [`SKEW_STEPS`],
/// and that step is after `last_used_step`.
///
/// A code is accepted once, and this alone does not see to that. The step it returns counts
/// only once the caller has claimed it in the database, with an update of `last_used_step`
/// that is conditional on the stored step being lower and that changed a row: of two requests
/// with the same code, both get the step here and one gets the row. Comparing with a
/// `last_used_step` read earlier is not that claim.
///
/// The codes of all candidate steps are computed before the first is compared, and every one
/// is compared in constant time (`matching_step`). Should two candidate steps have the same
/// code (one pair of neighbours in a million does), the later step is the match, so while
/// both are within the skew, that code is not accepted a second time for the other. Once the
/// earlier of two such steps was used and has left the window, the code is accepted again as
/// the later step's: that is the app's next code, which nothing can tell from a repeat.
pub fn verify(
    secret: &Secret,
    code: &Code,
    now_ms: i64,
    last_used_step: Option<i64>,
) -> Option<i64> {
    let candidates = candidates(secret, now_ms);
    matching_step(&candidates, code, constant_time_eq)
        .filter(|step| last_used_step.is_none_or(|last| *step > last))
}

/// The code an Authenticator-App with `secret` shows at `now_ms`: the app's side of a login,
/// for the tests of what takes a code.
#[cfg(any(test, feature = "test-support"))]
pub fn code_at(secret: &Secret, now_ms: i64) -> String {
    let seconds = u64::try_from(now_ms.div_euclid(1000)).expect("a time since 1970");
    builder(secret)
        .build()
        .expect("six digits, a 30 second step and a 20 byte secret are within RFC 6238")
        .generate(seconds)
        .to_string()
}

/// [`otpauth_url`] made no URL. The crate's own error quotes the account name, which is the
/// login email and goes into no log; this one does not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("no otpauth URL: the account name is empty or has a colon")]
pub struct NoOtpauthUrl;

/// The `otpauth://totp/…` URL an Authenticator-App is set up with (as a QR code): the secret
/// in base32, the issuer [`SITE_NAME`] and `email`, the login email, as the account's name.
/// The crate writes the algorithm, the digits and the period into the URL only where they
/// differ from SHA-1, 6 and 30, which is what an app assumes for a URL without them.
///
/// The one input this refuses is an account name that is empty or has a colon (the URL's
/// label splits issuer and account at the first one). `parse_login_email` lets no such
/// address through, so for a login email an error is a failure of the server. Everything
/// else the crate can refuse is a constant of the login, not an input.
pub fn otpauth_url(secret: &Secret, email: &str) -> Result<String, NoOtpauthUrl> {
    let url = builder(secret)
        .with_issuer(Some(SITE_NAME))
        .with_account_name(email)
        .build()
        .and_then(|totp| totp.to_url());
    match url {
        Err(TotpError::AccountNameNotSet | TotpError::InvalidAccountName { .. }) => {
            Err(NoOtpauthUrl)
        }
        url => Ok(url.expect(
            "the site's name has no colon, and six digits, a 30 second step and a 20 byte \
             secret are within RFC 6238",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::email::parse_login_email;
    use std::cell::Cell;
    use std::collections::HashSet;
    use totp_rs::Totp;

    /// The secret of RFC 6238's test vectors (Appendix B), 20 bytes of ASCII.
    const RFC_SECRET: Secret = Secret(*b"12345678901234567890");
    const STEP_MS: i64 = 30_000;

    /// The code of `step`, as an app shows it.
    fn code_of(step: i64) -> String {
        builder(&RFC_SECRET)
            .build()
            .unwrap()
            .generate(u64::try_from(step).unwrap() * STEP_SECONDS)
            .to_string()
    }

    /// [`verify`] for the RFC's secret and a code of the right shape.
    fn verified(code: &str, now_ms: i64, last_used_step: Option<i64>) -> Option<i64> {
        let code = parse_code(code).expect("six digits");
        verify(&RFC_SECRET, &code, now_ms, last_used_step)
    }

    #[test]
    fn the_settings_are_the_ones_code_apps_expect() {
        let totp = builder(&RFC_SECRET).build().unwrap();
        assert_eq!(totp.algorithm(), Algorithm::SHA1);
        assert_eq!(totp.digits(), 6);
        assert_eq!(totp.step(), 30);
        assert_eq!(totp.skew(), 1);
        assert_eq!(totp.secret().as_bytes(), RFC_SECRET.as_bytes());
    }

    /// RFC 6238 Appendix B, the SHA-1 rows. The RFC prints 8 digits; a code of 6 is their
    /// last 6.
    #[test]
    fn the_rfc_6238_sha1_vectors_are_accepted_at_their_time() {
        for (seconds, eight_digits, code) in [
            (59, "94287082", "287082"),
            (1_111_111_109, "07081804", "081804"),
            (1_111_111_111, "14050471", "050471"),
            (1_234_567_890, "89005924", "005924"),
            (2_000_000_000, "69279037", "279037"),
            (20_000_000_000, "65353130", "353130"),
        ] {
            assert_eq!(&eight_digits[2..], code);
            let step = seconds / 30;
            assert_eq!(code_of(step), code, "{seconds}");
            assert_eq!(
                verified(code, seconds * 1000, None),
                Some(step),
                "{seconds}"
            );
            // The same code with another secret is none.
            let other = Secret([7; SECRET_BYTES]);
            let code = parse_code(code).unwrap();
            assert_eq!(verify(&other, &code, seconds * 1000, None), None);
        }
    }

    /// A step whose code none of the four on either side has, so each refusal below (of a
    /// server up to three steps off, with its window of one more) is of the step and not a
    /// chance.
    const STEP: i64 = 41_152_263;

    #[test]
    fn the_steps_around_the_test_step_have_codes_of_their_own() {
        let codes: HashSet<String> = (STEP - 4..=STEP + 4).map(code_of).collect();
        assert_eq!(codes.len(), 9);
        assert_eq!(code_of(STEP), "005924");
    }

    #[test]
    fn a_step_starts_at_its_first_millisecond_and_ends_with_its_last() {
        let first = STEP * STEP_MS;
        let last = first + STEP_MS - 1;
        assert_eq!(candidates(&RFC_SECRET, first)[1], (STEP, code_of(STEP)));
        assert_eq!(candidates(&RFC_SECRET, last)[1], (STEP, code_of(STEP)));
        assert_eq!(
            candidates(&RFC_SECRET, first - 1)[1],
            (STEP - 1, code_of(STEP - 1))
        );
        assert_eq!(
            candidates(&RFC_SECRET, last + 1)[1],
            (STEP + 1, code_of(STEP + 1))
        );
        // The code two steps ahead becomes one step ahead with the next step's first
        // millisecond, and the one a step behind becomes two behind.
        let ahead = code_of(STEP + 2);
        assert_eq!(verified(&ahead, last, None), None);
        assert_eq!(verified(&ahead, last + 1, None), Some(STEP + 2));
        let behind = code_of(STEP - 1);
        assert_eq!(verified(&behind, last, None), Some(STEP - 1));
        assert_eq!(verified(&behind, last + 1, None), None);
    }

    #[test]
    fn one_step_off_either_way_is_accepted_and_two_are_not() {
        let code = code_of(STEP);
        // The clock of the app one step behind the server's, the same, one step ahead: over
        // the whole of each step.
        for server_step in [STEP - 1, STEP, STEP + 1] {
            for now in [server_step * STEP_MS, (server_step + 1) * STEP_MS - 1] {
                assert_eq!(verified(&code, now, None), Some(STEP), "{now}");
            }
        }
        for server_step in [STEP - 3, STEP - 2, STEP + 2, STEP + 3] {
            for now in [server_step * STEP_MS, (server_step + 1) * STEP_MS - 1] {
                assert_eq!(verified(&code, now, None), None, "{now}");
            }
        }
    }

    #[test]
    fn the_candidates_are_the_current_step_and_one_on_either_side() {
        let now = STEP * STEP_MS + 12_345;
        assert_eq!(
            candidates(&RFC_SECRET, now),
            [
                (STEP - 1, code_of(STEP - 1)),
                (STEP, code_of(STEP)),
                (STEP + 1, code_of(STEP + 1)),
            ]
        );
        // No step before the first.
        assert_eq!(
            candidates(&RFC_SECRET, 29_999),
            [(0, code_of(0)), (1, code_of(1))]
        );
        assert_eq!(verified(&code_of(0), 0, None), Some(0));
        // No time before 1970, and no overflow at the end of time.
        assert_eq!(candidates(&RFC_SECRET, -1), []);
        assert_eq!(verified(&code_of(0), -1, None), None);
        assert_eq!(candidates(&RFC_SECRET, i64::MAX).len(), 3);
    }

    /// Steps 910737 and 910738 of the RFC's secret have the same code.
    const TWIN: i64 = 910_737;

    /// The step [`matching_step`] finds for `code` among the candidates at `now_ms`, and how
    /// many of them it compared with the code.
    fn counted_match(code: &str, now_ms: i64) -> (Option<i64>, usize) {
        let candidates = candidates(&RFC_SECRET, now_ms);
        let code = parse_code(code).unwrap();
        let comparisons = Cell::new(0);
        let matched = matching_step(&candidates, &code, |candidate, typed| {
            comparisons.set(comparisons.get() + 1);
            candidate == typed
        });
        (matched, comparisons.get())
    }

    #[test]
    fn every_candidate_is_compared_wherever_the_code_matches() {
        let now = STEP * STEP_MS;
        // The first candidate, the last, and none.
        assert_eq!(counted_match(&code_of(STEP - 1), now), (Some(STEP - 1), 3));
        assert_eq!(counted_match(&code_of(STEP + 1), now), (Some(STEP + 1), 3));
        assert_eq!(counted_match(&code_of(STEP + 2), now), (None, 3));
        // Two candidates at once: the first two, and the last two.
        let twin = code_of(TWIN);
        assert_eq!(code_of(TWIN + 1), twin);
        assert_eq!(
            counted_match(&twin, (TWIN + 1) * STEP_MS),
            (Some(TWIN + 1), 3)
        );
        assert_eq!(counted_match(&twin, TWIN * STEP_MS), (Some(TWIN + 1), 3));
        // As many comparisons as candidates, however many there are.
        assert_eq!(counted_match(&code_of(0), 0), (Some(0), 2));
        assert_eq!(counted_match(&code_of(0), -1), (None, 0));
    }

    #[test]
    fn a_code_is_accepted_once() {
        let now = STEP * STEP_MS;
        let code = code_of(STEP);
        assert_eq!(verified(&code, now, None), Some(STEP));
        assert_eq!(verified(&code, now, Some(STEP - 1)), Some(STEP));
        // The step that was used, and any before a later one that was.
        assert_eq!(verified(&code, now, Some(STEP)), None);
        assert_eq!(verified(&code, now, Some(STEP + 1)), None);
        assert_eq!(verified(&code_of(STEP - 1), now, Some(STEP)), None);
        // The next step's code works at once (an app a step ahead), and in its own step.
        let next = code_of(STEP + 1);
        assert_eq!(verified(&next, now, Some(STEP)), Some(STEP + 1));
        assert_eq!(verified(&next, now + STEP_MS, Some(STEP)), Some(STEP + 1));
        assert_eq!(verified(&next, now + STEP_MS, Some(STEP + 1)), None);
    }

    /// [`TWIN`] and the step after it have the same code, as have steps 153567 and 153569.
    #[test]
    fn of_two_steps_with_the_same_code_the_later_one_is_matched() {
        let code = code_of(TWIN);
        assert_eq!(code, "911617");
        assert_eq!(code_of(TWIN + 1), code);
        // Both in the window, from either side: the match is the later step, and with it
        // stored the code is not taken again.
        for now in [TWIN * STEP_MS, (TWIN + 1) * STEP_MS] {
            assert_eq!(verified(&code, now, None), Some(TWIN + 1));
            assert_eq!(verified(&code, now, Some(TWIN + 1)), None);
        }
        // Only the earlier one in the window: it is the match. A step later the code is the
        // later step's, and is taken a second time.
        assert_eq!(verified(&code, (TWIN - 1) * STEP_MS, None), Some(TWIN));
        assert_eq!(verified(&code, TWIN * STEP_MS, Some(TWIN)), Some(TWIN + 1));

        const APART: i64 = 153_567;
        let code = code_of(APART);
        assert_eq!(code, "468457");
        assert_eq!(code_of(APART + 2), code);
        assert_ne!(code_of(APART + 1), code);
        let between = (APART + 1) * STEP_MS;
        assert_eq!(verified(&code, between, None), Some(APART + 2));
        assert_eq!(verified(&code, between, Some(APART + 2)), None);
    }

    #[test]
    fn whitespace_in_a_code_is_ignored() {
        let now = STEP * STEP_MS;
        for code in [
            "005924",
            "005 924",
            " 005924 ",
            "00 59 24",
            "005\u{a0}924",
            "005\u{202f}924",
            "\t005924\r\n",
            "0 0 5 9 2 4",
        ] {
            let parsed = parse_code(code).unwrap_or_else(|| panic!("{code:?}"));
            assert_eq!(
                verify(&RFC_SECRET, &parsed, now, None),
                Some(STEP),
                "{code:?}"
            );
        }
    }

    #[test]
    fn anything_but_six_ascii_digits_is_no_code() {
        for code in [
            "",
            " ",
            "   \n",
            // 5 and 7 digits, also where the number is a code's.
            "05924",
            "5924",
            "00592",
            "0005924",
            "0059240",
            "005 9240",
            // Digits of other scripts, of the right count in characters or in bytes.
            "００５９２４",
            "٠٠٥٩٢٤",
            "００",
            "0059２",
            // What a number parser would take.
            "+05924",
            "-05924",
            "5924e0",
            "0x5924",
            "00592a",
            "005-924",
            "005.924",
            "005924\u{0}",
            // Zero-width characters are no whitespace: a zero width space, a word joiner and
            // a byte order mark.
            "005\u{200b}924",
            "005\u{2060}924",
            "\u{feff}005924",
        ] {
            assert!(parse_code(code).is_none(), "{code:?}");
        }
    }

    /// What the tests of the routes type as the app's code is what the app shows: the code of
    /// the step of that moment, over the whole step.
    #[test]
    fn the_code_of_a_secret_at_a_time_is_the_code_of_that_step() {
        for now in [
            STEP * STEP_MS,
            STEP * STEP_MS + 12_345,
            (STEP + 1) * STEP_MS - 1,
        ] {
            assert_eq!(code_at(&RFC_SECRET, now), code_of(STEP), "{now}");
            assert_eq!(verified(&code_at(&RFC_SECRET, now), now, None), Some(STEP));
        }
        assert_eq!(
            code_at(&RFC_SECRET, (STEP + 1) * STEP_MS),
            code_of(STEP + 1)
        );
        // RFC 6238, Appendix B.
        assert_eq!(code_at(&RFC_SECRET, 59_000), "287082");
    }

    #[test]
    fn a_new_secret_is_20_random_bytes() {
        let (one, other) = (new_secret(), new_secret());
        assert_eq!(one.as_bytes().len(), 20);
        assert_ne!(one.as_bytes(), other.as_bytes());
        assert_ne!(one.as_bytes(), &[0; 20]);
        // Usable as it is.
        let now = STEP * STEP_MS;
        let (_, code) = candidates(&one, now).swap_remove(1);
        let code = parse_code(&code).unwrap();
        assert_eq!(verify(&one, &code, now, None), Some(STEP));
    }

    #[test]
    fn a_stored_secret_is_read_back_only_at_its_length() {
        let stored = new_secret().as_bytes().to_vec();
        let read = Secret::from_stored(&stored).unwrap();
        assert_eq!(read.as_bytes()[..], stored[..]);
        for length in [0, 16, 19, 21, 32] {
            assert!(Secret::from_stored(&vec![1; length]).is_none(), "{length}");
        }
    }

    /// The RFC's secret is the bytes of ASCII digits and its codes are digits, so a debug
    /// text with any of them, as characters, decimal numbers or hex, has a digit.
    #[test]
    fn neither_a_secret_nor_a_code_shows_in_debug_output() {
        #[derive(Debug)]
        struct Setup {
            user_id: &'static str,
            secret: Secret,
            typed: Option<Code>,
        }
        let setup = Setup {
            user_id: "anna",
            secret: RFC_SECRET,
            typed: parse_code("005924"),
        };
        assert_eq!(setup.user_id, "anna");
        assert!(setup.typed.is_some());
        assert_eq!(format!("{:?}", setup.secret), "Secret(…)");
        assert_eq!(
            format!("{setup:?}"),
            "Setup { user_id: \"anna\", secret: Secret(…), typed: Some(Code(…)) }"
        );
        for text in [format!("{setup:?}"), format!("{setup:#?}")] {
            assert!(!text.bytes().any(|byte| byte.is_ascii_digit()), "{text}");
        }
    }

    /// The parts an app reads from the URL.
    fn read_back(url: &str) -> Totp {
        Totp::from_url(url).unwrap()
    }

    #[test]
    fn an_app_reads_the_secret_and_the_settings_back_from_the_url() {
        let url = otpauth_url(&RFC_SECRET, "anna@example.org").unwrap();
        // The base32 of the RFC's secret, without padding.
        assert_eq!(
            url,
            "otpauth://totp/Queer%20Augsburg:anna%40example.org\
             ?secret=GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ&issuer=Queer%20Augsburg"
        );
        let read = read_back(&url);
        assert_eq!(read.secret().as_bytes(), RFC_SECRET.as_bytes());
        assert_eq!(read.issuer(), Some("Queer Augsburg"));
        assert_eq!(read.issuer(), Some(SITE_NAME));
        assert_eq!(read.account_name(), "anna@example.org");
        assert_eq!(read.algorithm(), Algorithm::SHA1);
        assert_eq!(read.digits(), DIGITS);
        assert_eq!(read.step(), STEP_SECONDS);
        // So the app shows the codes the server expects.
        let now = STEP * STEP_MS;
        let code = read
            .generate(u64::try_from(now / 1000).unwrap())
            .to_string();
        assert_eq!(verified(&code, now, None), Some(STEP));

        let secret = new_secret();
        let read = read_back(&otpauth_url(&secret, "anna@example.org").unwrap());
        assert_eq!(read.secret().as_bytes(), secret.as_bytes());
    }

    /// The key as text is the URL's `secret`, which an app reads back to the same bytes.
    #[test]
    fn the_key_as_text_is_the_secret_of_the_url() {
        assert_eq!(RFC_SECRET.base32(), "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ");
        for secret in [RFC_SECRET, new_secret(), Secret([0; SECRET_BYTES])] {
            let text = secret.base32();
            assert_eq!(text.len(), 32);
            assert!(text
                .bytes()
                .all(|byte| byte.is_ascii_uppercase() || (b'2'..=b'7').contains(&byte)));
            let url = otpauth_url(&secret, "anna@example.org").unwrap();
            assert!(url.contains(&format!("?secret={text}&")), "{url}");
            assert_eq!(read_back(&url).secret().as_bytes(), secret.as_bytes());
        }
    }

    #[test]
    fn an_address_is_escaped_in_the_url_and_read_back_as_it_was() {
        for email in [
            "anna+qa@example.org",
            "Anna.Beispiel@Example.ORG",
            "jörg@bücher.example",
            // Every character a local part may have that means something in a URL, and a
            // percent sign before what would be a colon's escape.
            "a&b=c?d#e/f@example.org",
            "an%3Ana@example.org",
            "100%@example.org",
            "!#$%&'*+-/=?^_`{|}~@example.org",
        ] {
            assert_eq!(
                parse_login_email(email).as_deref(),
                Some(email),
                "a login email: {email}"
            );
            let url = otpauth_url(&RFC_SECRET, email).unwrap();
            let label = url
                .strip_prefix("otpauth://totp/Queer%20Augsburg:")
                .and_then(|rest| {
                    rest.strip_suffix(
                        "?secret=GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ&issuer=Queer%20Augsburg",
                    )
                })
                .unwrap_or_else(|| panic!("{url}"));
            assert!(
                label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"-_.~%".contains(&byte)),
                "{label}"
            );
            let read = read_back(&url);
            assert_eq!(read.account_name(), email);
            assert_eq!(read.issuer(), Some(SITE_NAME));
            assert_eq!(read.secret().as_bytes(), RFC_SECRET.as_bytes());
        }
    }

    /// The label of the URL splits issuer and account at the first colon, so the crate takes
    /// no account name with one. The address rules take none either.
    #[test]
    fn no_login_email_has_a_colon() {
        for email in [
            "an:na@example.org",
            ":anna@example.org",
            "anna:@example.org",
            "anna@exam:ple.org",
            "anna@example.org:25",
            "mailto:anna@example.org",
            "a@[IPv6:::1]",
            "a@::1",
            "a@2001:db8::1",
            "\"an:na\"@example.org",
        ] {
            assert_eq!(parse_login_email(email), None, "{email}");
            assert_eq!(
                otpauth_url(&RFC_SECRET, email),
                Err(NoOtpauthUrl),
                "{email}"
            );
        }
        assert_eq!(otpauth_url(&RFC_SECRET, ""), Err(NoOtpauthUrl));
        // What the caller logs names no address.
        assert_eq!(
            NoOtpauthUrl.to_string(),
            "no otpauth URL: the account name is empty or has a colon"
        );
    }
}
