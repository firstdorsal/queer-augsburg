//! Login emails as members type them. The canonical form is made by Postgres, the SQL
//! function `fold_login_email` (migrations-sql/0002_own_auth.sql: trimmed, lower case by the
//! builtin provider's Unicode case mapping, NFC), in every statement that stores or looks one
//! up, so the server, the import tool and the tests fold the same way.

use crate::utils::mailbox_of;
use unicode_normalization::UnicodeNormalization;

/// The most a login email may have, in bytes (RFC 5321's path limit minus the brackets).
pub const MAX_EMAIL_BYTES: usize = 254;

/// The address without the whitespace around it and in Unicode normalization form NFC, if it
/// can receive our mail: one the mail transport addresses a mail to (`utils::mailbox_of`,
/// what `utils::SmtpMail` reads a recipient with) exactly as it is spelled here, at most
/// [`MAX_EMAIL_BYTES`], with no control characters. `None` otherwise: also for a spelling the
/// transport would read as something else (a display name), for a quoted local part, which
/// spells one mailbox in more than one way (`"anna"@example.org` is `anna@example.org`) that
/// the fold keeps apart, so one mailbox would get several accounts, and for an IP address in
/// place of a domain (`anna@[192.0.2.1]`, `anna@192.0.2.1`, `anna@2001:db8::1`, the last
/// one taken by the transport since lettre 0.11.26), which no member's mail needs and whose
/// IPv6 forms have the colons an Authenticator-App's label cannot take
/// (`totp::otpauth_url`). Not lower-cased (see the module comment);
/// NFC here too, so the length is counted and the address checked as it will be stored,
/// whichever form the keyboard sent.
pub fn parse_login_email(raw: &str) -> Option<String> {
    let normalized: String = raw.trim().nfc().collect();
    if normalized.is_empty()
        || normalized.len() > MAX_EMAIL_BYTES
        || normalized.chars().any(char::is_control)
    {
        return None;
    }
    let mailbox = mailbox_of(&normalized).ok()?;
    let as_spelled = mailbox.name.is_none()
        && !mailbox.email.user().starts_with('"')
        && !mailbox.email.domain().starts_with('[')
        && mailbox.email.domain().parse::<std::net::IpAddr>().is_err()
        && mailbox.email.to_string() == normalized;
    as_spelled.then_some(normalized)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usable_addresses_come_back_trimmed_and_unfolded() {
        for (raw, parsed) in [
            ("anna@example.org", "anna@example.org"),
            ("  Anna@Example.ORG \n", "Anna@Example.ORG"),
            ("anna+qa@example.org", "anna+qa@example.org"),
            (
                "anna.beispiel@sub.example.org",
                "anna.beispiel@sub.example.org",
            ),
            // Internationalized domains and local parts (RFC 6531): lettre sends them.
            ("anna@bücher.example", "anna@bücher.example"),
            ("jörg@example.org", "jörg@example.org"),
        ] {
            assert_eq!(parse_login_email(raw).as_deref(), Some(parsed), "{raw:?}");
            // The transport addresses the mail to exactly this address.
            let mailbox = mailbox_of(parsed).unwrap();
            assert_eq!(mailbox.name, None, "{raw:?}");
            assert_eq!(mailbox.email.to_string(), parsed, "{raw:?}");
        }
    }

    /// "ö" as one code point (NFC) and as "o" with a combining diaeresis (NFD) are one
    /// address, in the local part and in the domain.
    #[test]
    fn decomposed_characters_come_back_composed() {
        let composed = "j\u{f6}rg@b\u{fc}cher.example";
        let decomposed = "jo\u{308}rg@bu\u{308}cher.example";
        assert_ne!(composed, decomposed);
        assert_eq!(parse_login_email(decomposed).as_deref(), Some(composed));
        assert_eq!(parse_login_email(composed).as_deref(), Some(composed));
        // Counted as stored: 2 bytes for "ö", not 3 for "o" and the mark.
        assert_eq!(
            parse_login_email(decomposed).map(|address| address.len()),
            Some(composed.len())
        );
    }

    #[test]
    fn unusable_addresses_are_refused() {
        for raw in [
            "",
            "   ",
            "anna",
            "anna@",
            "@example.org",
            "anna example@example.org",
            "anna@@example.org",
            "anna@exa mple.org",
            "anna@example.org\u{0}",
            "anna\u{7}@example.org",
            "an\nna@example.org",
            "anna@example.org, bob@example.org",
            "Anna <anna@example.org>",
            "<anna@example.org>",
            // A quoted local part, which the transport sends to as spelled, and IP addresses
            // in place of a domain, which it sends to as well.
            "\"a b\"@example.org",
            "\"anna\"@example.org",
            "a@[127.0.0.1]",
            "a@[IPv6:::1]",
            "a@192.0.2.1",
            "a@::1",
            "a@2001:db8::1",
            "a@::ffff:192.0.2.1",
        ] {
            assert_eq!(parse_login_email(raw), None, "{raw:?}");
        }
    }

    /// 64 characters of local part (lettre's limit) and a domain of labels up to 63.
    fn address_of(domain_tail: &str) -> String {
        format!(
            "{}@{}.{}.{domain_tail}.de",
            "a".repeat(64),
            "b".repeat(63),
            "c".repeat(63)
        )
    }

    #[test]
    fn the_length_limit_is_in_bytes_after_trimming() {
        let longest = address_of(&"d".repeat(58));
        assert_eq!(longest.len(), MAX_EMAIL_BYTES);
        assert_eq!(
            parse_login_email(&format!("  {longest}\t")).as_deref(),
            Some(longest.as_str())
        );
        let too_long = address_of(&"d".repeat(59));
        assert!(
            too_long.parse::<lettre::Address>().is_ok(),
            "lettre takes it"
        );
        assert_eq!(parse_login_email(&too_long), None);
        // Multi-byte characters count as their bytes: 29 of them are 58 bytes.
        assert_eq!(
            parse_login_email(&address_of(&"ü".repeat(29))).map(|address| address.len()),
            Some(254)
        );
        assert_eq!(
            parse_login_email(&address_of(&format!("{}d", "ü".repeat(29)))),
            None
        );
    }
}
