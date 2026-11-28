//! The WebAuthn relying party and what the browser gets of a ceremony.

use super::tokens::{hmac256, HmacPurpose};
use crate::types::{
    PasskeyAlgorithm, PasskeyAttestation, PasskeyAuthenticatorSelection, PasskeyCreationOptions,
    PasskeyCredentialProtection, PasskeyCredentialType, PasskeyDescriptor,
    PasskeyRegistrationExtensions, PasskeyRelyingParty, PasskeyRequestOptions, PasskeyResidentKey,
    PasskeyUser, PasskeyUserVerification,
};
use anyhow::{bail, ensure};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use std::num::NonZeroU64;
use std::ops::RangeInclusive;
use url::Url;
use webauthn_rs::prelude::{CreationChallengeResponse, RequestChallengeResponse};
use webauthn_rs::{Webauthn, WebauthnBuilder};
use webauthn_rs_proto::{
    AllowCredentials, AttestationConveyancePreference, AuthenticatorSelectionCriteria, CredProtect,
    CredentialProtectionPolicy, PubKeyCredParams, PublicKeyCredentialCreationOptions,
    PublicKeyCredentialDescriptor, PublicKeyCredentialRequestOptions, RelyingParty,
    RequestAuthenticationExtensions, RequestRegistrationExtensions, User, UserVerificationPolicy,
};

pub const RP_NAME: &str = "Queer Augsburg";

/// The relying party of the website: its host is the RP id, its origin the only one allowed.
/// A passkey made for one website (the dev domain, localhost) never works on another.
pub fn relying_party(ui_origin: &Url) -> anyhow::Result<Webauthn> {
    let Some(rp_id) = ui_origin.host_str() else {
        anyhow::bail!("uiOrigin has no host");
    };
    Ok(WebauthnBuilder::new(rp_id, ui_origin)?
        .rp_name(RP_NAME)
        .build()?)
}

/// The lengths of a credential id a registration may have, in bytes: at least the 16 of the
/// WebAuthn spec's minimum, at most its 1023 (Level 3, which says a relying party should
/// refuse a longer one). webauthn-rs accepts up to 4096. A client registering with
/// attestation "none" picks its id freely, and every id of an account goes into each
/// email-first start for its address and into the stored ceremony, so the bound keeps both
/// small.
pub const CREDENTIAL_ID_LENGTHS: RangeInclusive<usize> = 16..=1023;

/// How many entries a decoy has, `(value, weight)`.
///
/// The decoys' shapes are fixed here instead of taken from the stored passkeys: every stored
/// passkey can be one a client registered (attestation "none" lets it choose its credential
/// ids), so a distribution drawn from them is one a client can move, and a decoy that moves
/// while a real account's answer stays tells the two apart. Fixed, a decoy never changes. What
/// remains: an account whose passkeys have a number or a length outside these values is told
/// from a decoy by that, and so is one whose ids have a structure of their authenticator's
/// that the decoys do not imitate. The one structure they do imitate is the random UUID
/// ([`DECOY_UUID_LENGTH`]).
pub const DECOY_COUNTS: Weights<3> = Weights::new([(1, 6), (2, 3), (3, 1)]);

/// The length in bytes of each entry of a decoy, `(value, weight)` ([`DECOY_COUNTS`]).
pub const DECOY_LENGTHS: Weights<4> = Weights::new([(16, 1), (20, 1), (32, 1), (64, 1)]);

/// The length of a credential id that is a UUID. Password managers that name their passkeys
/// by a random UUID (Bitwarden, Vaultwarden) send its 16 bytes, which carry the version and
/// variant bits of RFC 9562; of uniform bytes one in 64 does. Half the decoy entries of this
/// length get those bits ([`as_random_uuid`]), so an id shaped like a UUID says little about
/// whether it is a passkey or a decoy, and one not shaped like it as little.
pub const DECOY_UUID_LENGTH: usize = 16;

/// Values to draw from, `(value, weight)`, with weight above zero in total, so every draw lands
/// on a value. Built in `const` items, where a table without weight fails the build:
///
/// ```compile_fail
/// # use backend::auth::webauthn::Weights;
/// const _: Weights<2> = Weights::new([(1, 0), (2, 0)]);
/// ```
///
/// ```compile_fail
/// # use backend::auth::webauthn::Weights;
/// const _: Weights<0> = Weights::new([]);
/// ```
///
/// The same item with a weight compiles, so it is the missing weight that is refused:
///
/// ```
/// # use backend::auth::webauthn::Weights;
/// const _: Weights<2> = Weights::new([(1, 0), (2, 1)]);
/// ```
pub struct Weights<const N: usize> {
    entries: [(usize, u64); N],
    total: NonZeroU64,
    last: usize,
}

impl<const N: usize> Weights<N> {
    /// Panics without weight in total, which in a `const` item stops the build.
    pub const fn new(entries: [(usize, u64); N]) -> Self {
        let mut total = 0u64;
        let mut index = 0;
        while index < N {
            total += entries[index].1;
            index += 1;
        }
        let Some(total) = NonZeroU64::new(total) else {
            panic!("a table to draw from needs weight above zero in total");
        };
        // A weight above zero, so at least one entry.
        let last = entries[N - 1].0;
        Self {
            entries,
            total,
            last,
        }
    }

    pub fn entries(&self) -> &[(usize, u64)] {
        &self.entries
    }
}

/// The credential ids handed out for an address without an account or without passkeys, so an
/// email-first login answers alike for every address: derived from HMAC-SHA256 under
/// `auth_keys.email_first_decoy` and the folded address, so stable across restarts. No
/// authenticator has them, so a ceremony with them can only fail. Their number and each one's
/// length are drawn, by the HMAC, from [`DECOY_COUNTS`] and [`DECOY_LENGTHS`], and so is
/// whether an entry of [`DECOY_UUID_LENGTH`] bytes is shaped like a UUID.
pub fn decoy_credential_ids(key: &[u8; 32], folded_email: &str) -> Vec<Vec<u8>> {
    let email = folded_email.as_bytes();
    let count = draw(
        &DECOY_COUNTS,
        hmac256(key, HmacPurpose::DecoyCount, &[email]),
    );
    (0..count as u64)
        .map(|entry| {
            let entry_bytes = entry.to_be_bytes();
            let length = draw(
                &DECOY_LENGTHS,
                hmac256(key, HmacPurpose::DecoyLength, &[&entry_bytes, email]),
            );
            let mut id = decoy_bytes(key, &entry_bytes, email, length);
            if length == DECOY_UUID_LENGTH
                && hmac256(key, HmacPurpose::DecoyShape, &[&entry_bytes, email])[0] & 1 == 1
            {
                as_random_uuid(&mut id);
            }
            id
        })
        .collect()
}

/// Gives 16 bytes the version (4, random) and the variant (RFC 9562) of a random UUID.
fn as_random_uuid(id: &mut [u8]) {
    id[6] = (id[6] & 0x0f) | 0x40;
    id[8] = (id[8] & 0x3f) | 0x80;
}

/// Whether 16 bytes have the version and variant bits of a random UUID.
#[cfg(test)]
fn is_random_uuid(id: &[u8]) -> bool {
    id[6] & 0xf0 == 0x40 && id[8] & 0xc0 == 0x80
}

/// `length` bytes of an entry's id: HMAC blocks of a counter, concatenated.
fn decoy_bytes(key: &[u8; 32], entry: &[u8; 8], email: &[u8], length: usize) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(length + 32);
    let mut block = 0u64;
    while bytes.len() < length {
        let block_bytes = block.to_be_bytes();
        bytes.extend_from_slice(&hmac256(
            key,
            HmacPurpose::DecoyId,
            &[entry, &block_bytes, email],
        ));
        block += 1;
    }
    bytes.truncate(length);
    bytes
}

/// The value at the point `mac` of the cumulative distribution of `weights`. The point lies
/// below the total, so the loop returns; the last value after it is the one the loop's last
/// step would give.
fn draw<const N: usize>(weights: &Weights<N>, mac: [u8; 32]) -> usize {
    let mut point = [0u8; 8];
    point.copy_from_slice(&mac[..8]);
    let mut position = u64::from_be_bytes(point) % weights.total;
    for &(value, weight) in &weights.entries {
        if position < weight {
            return value;
        }
        position -= weight;
    }
    weights.last
}

/// The options of a login for the browser: the `publicKey` member of webauthn-rs's challenge.
/// `mediation` stays on the server: whether to use the autofill is the page's choice.
pub fn login_options(challenge: RequestChallengeResponse) -> anyhow::Result<PasskeyRequestOptions> {
    let PublicKeyCredentialRequestOptions {
        challenge,
        timeout,
        rp_id,
        allow_credentials,
        user_verification,
        hints,
        extensions,
    } = challenge.public_key;
    ensure!(hints.is_none(), "webauthn-rs asked for login hints");
    // A discoverable login asks for `uvm` only, which no browser implements (the WebAuthn
    // client extension inputs of the DOM, and `@simplewebauthn/browser`'s options, do not
    // have it): it is left out, and the browser does what it does without it. Any other login
    // extension would change what the browser does, and is refused instead of dropped.
    if let Some(RequestAuthenticationExtensions {
        appid,
        uvm: _,
        hmac_get_secret,
    }) = extensions
    {
        ensure!(
            appid.is_none() && hmac_get_secret.is_none(),
            "webauthn-rs asked for login extensions the browser options do not carry"
        );
    }
    let allow_credentials = allow_credentials
        .into_iter()
        .map(|AllowCredentials { type_, id, .. }| descriptor(&type_, &id))
        .collect::<anyhow::Result<_>>()?;
    Ok(PasskeyRequestOptions {
        challenge: URL_SAFE_NO_PAD.encode(challenge),
        timeout,
        rp_id,
        allow_credentials,
        user_verification: user_verification_of(user_verification),
    })
}

/// An email-first login's options with the given credential ids in `allowCredentials`, all
/// without `transports` ([`PasskeyDescriptor`]): a decoy has none, so no real entry may have
/// them either, or the answer would tell an account with passkeys from an address without.
pub fn with_allowed_credentials(
    mut options: PasskeyRequestOptions,
    ids: &[Vec<u8>],
) -> PasskeyRequestOptions {
    options.allow_credentials = ids
        .iter()
        .map(|id| PasskeyDescriptor {
            type_: PasskeyCredentialType::PublicKey,
            id: URL_SAFE_NO_PAD.encode(id),
        })
        .collect();
    options
}

/// The options of a registration for the browser, asking for a discoverable credential where
/// the authenticator can make one. webauthn-rs's passkey registration says
/// `residentKey: "discouraged"`, with which security keys, Windows Hello and some password
/// managers make a credential the browser cannot offer for a login with an empty address
/// field. "preferred" changes only the authenticator's choice: webauthn-rs does not check
/// residency when it finishes the registration, and `requireResidentKey` stays `false`, so an
/// authenticator without room for one still registers (that passkey then works email first).
/// An error if webauthn-rs made options without the selection this changes.
pub fn registration_options(
    challenge: CreationChallengeResponse,
) -> anyhow::Result<PasskeyCreationOptions> {
    let PublicKeyCredentialCreationOptions {
        rp: RelyingParty {
            name: rp_name,
            id: rp_id,
        },
        user,
        challenge,
        pub_key_cred_params,
        timeout,
        exclude_credentials,
        authenticator_selection,
        hints,
        attestation,
        attestation_formats,
        extensions,
    } = challenge.public_key;
    ensure!(hints.is_none(), "webauthn-rs asked for registration hints");
    ensure!(
        attestation_formats.is_none(),
        "webauthn-rs named attestation formats"
    );
    let Some(AuthenticatorSelectionCriteria {
        authenticator_attachment,
        resident_key: _,
        require_resident_key: _,
        user_verification,
    }) = authenticator_selection
    else {
        bail!("webauthn-rs made registration options without authenticatorSelection");
    };
    ensure!(
        authenticator_attachment.is_none(),
        "webauthn-rs asked for an authenticator attachment"
    );
    let User {
        id: user_id,
        name: user_name,
        display_name,
    } = user;
    Ok(PasskeyCreationOptions {
        rp: PasskeyRelyingParty {
            name: rp_name,
            id: rp_id,
        },
        user: PasskeyUser {
            id: URL_SAFE_NO_PAD.encode(user_id),
            name: user_name,
            display_name,
        },
        challenge: URL_SAFE_NO_PAD.encode(challenge),
        pub_key_cred_params: pub_key_cred_params
            .into_iter()
            .map(|PubKeyCredParams { type_, alg }| {
                Ok(PasskeyAlgorithm {
                    type_: credential_type(&type_)?,
                    alg,
                })
            })
            .collect::<anyhow::Result<_>>()?,
        timeout,
        exclude_credentials: exclude_credentials
            .map(|excluded| {
                excluded
                    .into_iter()
                    .map(|PublicKeyCredentialDescriptor { type_, id, .. }| descriptor(&type_, &id))
                    .collect::<anyhow::Result<_>>()
            })
            .transpose()?,
        authenticator_selection: PasskeyAuthenticatorSelection {
            resident_key: PasskeyResidentKey::Preferred,
            require_resident_key: false,
            user_verification: user_verification_of(user_verification),
        },
        attestation: attestation.map(|attestation| match attestation {
            AttestationConveyancePreference::None => PasskeyAttestation::None,
            AttestationConveyancePreference::Indirect => PasskeyAttestation::Indirect,
            AttestationConveyancePreference::Direct => PasskeyAttestation::Direct,
        }),
        extensions: extensions.map(registration_extensions).transpose()?,
    })
}

fn registration_extensions(
    extensions: RequestRegistrationExtensions,
) -> anyhow::Result<PasskeyRegistrationExtensions> {
    let RequestRegistrationExtensions {
        cred_protect,
        uvm,
        cred_props,
        min_pin_length,
        hmac_create_secret,
    } = extensions;
    ensure!(
        min_pin_length.is_none() && hmac_create_secret.is_none(),
        "webauthn-rs asked for registration extensions the browser options do not carry"
    );
    let (credential_protection_policy, enforce_credential_protection_policy) = match cred_protect {
        Some(CredProtect {
            credential_protection_policy,
            enforce_credential_protection_policy,
        }) => (
            Some(match credential_protection_policy {
                CredentialProtectionPolicy::UserVerificationOptional => {
                    PasskeyCredentialProtection::UserVerificationOptional
                }
                CredentialProtectionPolicy::UserVerificationOptionalWithCredentialIDList => {
                    PasskeyCredentialProtection::UserVerificationOptionalWithCredentialIdList
                }
                CredentialProtectionPolicy::UserVerificationRequired => {
                    PasskeyCredentialProtection::UserVerificationRequired
                }
            }),
            enforce_credential_protection_policy,
        ),
        None => (None, None),
    };
    Ok(PasskeyRegistrationExtensions {
        credential_protection_policy,
        enforce_credential_protection_policy,
        uvm,
        cred_props,
    })
}

fn credential_type(type_: &str) -> anyhow::Result<PasskeyCredentialType> {
    match type_ {
        "public-key" => Ok(PasskeyCredentialType::PublicKey),
        other => bail!("credential type {other:?}"),
    }
}

/// A credential named in the options; its transports are left out ([`PasskeyDescriptor`]).
fn descriptor(type_: &str, id: &[u8]) -> anyhow::Result<PasskeyDescriptor> {
    Ok(PasskeyDescriptor {
        type_: credential_type(type_)?,
        id: URL_SAFE_NO_PAD.encode(id),
    })
}

fn user_verification_of(policy: UserVerificationPolicy) -> PasskeyUserVerification {
    match policy {
        UserVerificationPolicy::Required => PasskeyUserVerification::Required,
        UserVerificationPolicy::Preferred => PasskeyUserVerification::Preferred,
        UserVerificationPolicy::Discouraged_DO_NOT_USE => PasskeyUserVerification::Discouraged,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_relying_party_is_the_website() {
        for origin in [
            "https://queer-augsburg.de",
            "https://qa-auth-web.dev.vindelicum.eu",
            "http://localhost:20431",
        ] {
            let url = Url::parse(origin).unwrap();
            let webauthn = relying_party(&url).unwrap();
            let (challenge, _) = webauthn.start_discoverable_authentication().unwrap();
            let options = serde_json::to_value(login_options(challenge).unwrap()).unwrap();
            assert_eq!(options["rpId"], url.host_str().unwrap(), "{origin}");
            assert_eq!(options["userVerification"], "required");
            assert!(options.get("mediation").is_none());
        }
    }

    #[test]
    fn decoys_are_stable_per_address_and_key() {
        let key = [7u8; 32];
        let a = decoy_credential_ids(&key, "anna@example.org");
        assert_eq!(a, decoy_credential_ids(&key, "anna@example.org"));
        assert_ne!(a, decoy_credential_ids(&key, "bob@example.org"));
        assert_ne!(a, decoy_credential_ids(&[8u8; 32], "anna@example.org"));
        // Entries of one decoy differ from each other.
        let many = (0..100)
            .map(|i| decoy_credential_ids(&key, &format!("a{i}@example.org")))
            .find(|decoy| decoy.len() == 3)
            .expect("one of 100 decoys has three entries");
        assert!(many[0] != many[1] && many[1] != many[2] && many[0] != many[2]);
    }

    /// Over many addresses, the decoys' number of entries and their lengths follow the fixed
    /// distribution, and use no other value.
    #[test]
    fn decoys_follow_their_fixed_distribution() {
        let key = [9u8; 32];
        let addresses = 20_000;
        let mut counts = std::collections::BTreeMap::<usize, u64>::new();
        let mut lengths = std::collections::BTreeMap::<usize, u64>::new();
        for i in 0..addresses {
            let decoy = decoy_credential_ids(&key, &format!("a{i}@example.org"));
            *counts.entry(decoy.len()).or_default() += 1;
            for id in decoy {
                *lengths.entry(id.len()).or_default() += 1;
            }
        }
        for (seen, expected) in [
            (&counts, DECOY_COUNTS.entries()),
            (&lengths, DECOY_LENGTHS.entries()),
        ] {
            let total: u64 = expected.iter().map(|(_, weight)| weight).sum();
            let seen_total: u64 = seen.values().sum();
            for (value, weight) in expected {
                let share = seen.get(value).copied().unwrap_or(0) as f64 / seen_total as f64;
                let expected_share = *weight as f64 / total as f64;
                assert!((share - expected_share).abs() < 0.02, "{value}: {seen:?}");
            }
            assert_eq!(
                seen.keys().copied().collect::<Vec<_>>(),
                expected.iter().map(|(value, _)| *value).collect::<Vec<_>>()
            );
        }
    }

    /// About half of the decoy entries as long as a UUID are shaped like a random one (the
    /// half that gets the bits, and one in 64 of the rest), the same ones every time; a
    /// password manager's UUID is then no rarer among decoys than among passkeys.
    #[test]
    fn half_the_decoys_as_long_as_a_uuid_are_shaped_like_one() {
        let key = [9u8; 32];
        let (mut of_uuid_length, mut shaped) = (0u32, 0u32);
        for i in 0..20_000 {
            let address = format!("a{i}@example.org");
            let decoy = decoy_credential_ids(&key, &address);
            assert_eq!(decoy, decoy_credential_ids(&key, &address), "{address}");
            for id in decoy.iter().filter(|id| id.len() == DECOY_UUID_LENGTH) {
                of_uuid_length += 1;
                shaped += u32::from(is_random_uuid(id));
            }
        }
        assert!(of_uuid_length > 5_000, "{of_uuid_length}");
        let share = f64::from(shaped) / f64::from(of_uuid_length);
        assert!(
            (0.45..=0.55).contains(&share),
            "{shaped} of {of_uuid_length}"
        );
        // The shape is the bits of a random UUID and nothing else of the id.
        let mut id = [0xffu8; 16];
        as_random_uuid(&mut id);
        assert_eq!(
            id,
            [
                0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x4f, 0xff, 0xbf, 0xff, 0xff, 0xff, 0xff, 0xff,
                0xff, 0xff
            ]
        );
        assert!(is_random_uuid(&id));
        assert_eq!(
            uuid::Uuid::from_bytes(id).get_version(),
            Some(uuid::Version::Random)
        );
        assert!(!is_random_uuid(&[0xff; 16]) && !is_random_uuid(&[0; 16]));
    }

    /// A decoy's entries are ids a registration could have stored.
    #[test]
    fn decoy_lengths_are_lengths_a_registration_may_have() {
        for &(length, _) in DECOY_LENGTHS.entries() {
            assert!(CREDENTIAL_ID_LENGTHS.contains(&length), "{length}");
        }
    }

    /// Every value with weight is drawn, at the points its weight covers; a value without
    /// weight never, at the start of the table or at its end.
    #[test]
    fn a_draw_reaches_every_value_and_none_without_weight() {
        let weights = Weights::new([(5, 1), (7, 1), (9, 0)]);
        assert_eq!(draw(&weights, [0; 32]), 5);
        assert_eq!(draw(&weights, [0xff; 32]), 7);
        let tail = Weights::new([(4, 0), (5, 2), (6, 1)]);
        let at = |point: u64| {
            let mut mac = [0u8; 32];
            mac[..8].copy_from_slice(&point.to_be_bytes());
            draw(&tail, mac)
        };
        assert_eq!([at(0), at(1), at(2), at(3), at(u64::MAX)], [5, 5, 6, 5, 5]);
        assert_eq!(draw(&Weights::new([(9, 3)]), [0x80; 32]), 9);
    }

    /// A table without weight is refused when it is built, so no draw ever meets one.
    #[test]
    #[should_panic(expected = "needs weight above zero in total")]
    fn a_table_without_weight_is_refused() {
        Weights::new([(1, 0), (2, 0)]);
    }

    fn webauthn() -> Webauthn {
        relying_party(&Url::parse("https://queer-augsburg.de").unwrap()).unwrap()
    }

    #[test]
    fn allowed_credentials_are_replaced_without_transports() {
        let (challenge, _) = webauthn().start_discoverable_authentication().unwrap();
        let options = login_options(challenge).unwrap();
        let challenge_text = options.challenge.clone();
        let replaced = with_allowed_credentials(options, &[vec![1, 2], vec![3]]);
        assert_eq!(
            serde_json::to_value(&replaced).unwrap()["allowCredentials"],
            serde_json::json!([
                {"type": "public-key", "id": "AQI"},
                {"type": "public-key", "id": "Aw"}
            ])
        );
        assert_eq!(replaced.challenge, challenge_text);
    }

    /// The typed options are, member for member, the JSON webauthn-rs makes: nothing lost and
    /// nothing added but the changes of this module.
    #[test]
    fn the_options_are_webauthn_rs_s_own() {
        let webauthn = webauthn();
        let (discoverable, _) = webauthn.start_discoverable_authentication().unwrap();
        let mut expected = serde_json::to_value(&discoverable).unwrap()["publicKey"].clone();
        // The one member left out, which no browser implements.
        assert_eq!(
            expected.as_object_mut().unwrap().remove("extensions"),
            Some(serde_json::json!({"uvm": true}))
        );
        let typed = serde_json::to_value(login_options(discoverable).unwrap()).unwrap();
        assert_eq!(typed, expected);

        let passkey = registered_passkey(&webauthn);
        let (email_first, _) = webauthn
            .start_passkey_authentication(std::slice::from_ref(&passkey))
            .unwrap();
        let mut expected = serde_json::to_value(&email_first).unwrap()["publicKey"].clone();
        for entry in expected["allowCredentials"].as_array_mut().unwrap() {
            entry.as_object_mut().unwrap().remove("transports");
        }
        let typed = serde_json::to_value(login_options(email_first).unwrap()).unwrap();
        assert_eq!(typed, expected);

        let (registration, _) = webauthn
            .start_passkey_registration(
                uuid::Uuid::new_v4(),
                "a@b.de",
                "a@b.de",
                Some(vec![passkey.cred_id().clone()]),
            )
            .unwrap();
        let mut expected = serde_json::to_value(&registration).unwrap()["publicKey"].clone();
        assert_eq!(
            expected["authenticatorSelection"]["residentKey"],
            "discouraged"
        );
        expected["authenticatorSelection"]["residentKey"] = "preferred".into();
        let typed = serde_json::to_value(registration_options(registration).unwrap()).unwrap();
        assert_eq!(typed, expected);
        assert_eq!(
            typed["authenticatorSelection"],
            serde_json::json!({
                "residentKey": "preferred",
                "requireResidentKey": false,
                "userVerification": "required"
            })
        );
        assert_eq!(typed["excludeCredentials"].as_array().unwrap().len(), 1);
    }

    /// Options without the selection that "preferred" goes into are an error, not options
    /// that silently ask for no discoverable credential.
    #[test]
    fn registration_options_without_a_selection_are_refused() {
        let (mut registration, _) = webauthn()
            .start_passkey_registration(uuid::Uuid::new_v4(), "a@b.de", "a@b.de", None)
            .unwrap();
        registration.public_key.authenticator_selection = None;
        let error = registration_options(registration).unwrap_err();
        assert!(
            error.to_string().contains("authenticatorSelection"),
            "{error}"
        );
    }

    /// A passkey of a software authenticator, registered with the relying party.
    fn registered_passkey(webauthn: &Webauthn) -> webauthn_rs::prelude::Passkey {
        use webauthn_authenticator_rs::{softpasskey::SoftPasskey, WebauthnAuthenticator};
        let (challenge, state) = webauthn
            .start_passkey_registration(uuid::Uuid::new_v4(), "a@b.de", "a@b.de", None)
            .unwrap();
        let credential = SoftPasskey::new(true)
            .do_registration(Url::parse("https://queer-augsburg.de").unwrap(), challenge)
            .unwrap();
        webauthn
            .finish_passkey_registration(&credential, &state)
            .unwrap()
    }
}
