//! The WebAuthn relying party, what the browser gets of a ceremony, and the check of a
//! passkey's answer to an assertion.

use super::store::StoredPasskey;
use super::SITE_NAME;
use crate::types::{
    PasskeyAlgorithm, PasskeyAttestation, PasskeyAuthenticatorSelection, PasskeyCreationOptions,
    PasskeyCredentialProtection, PasskeyCredentialType, PasskeyDescriptor,
    PasskeyRegistrationExtensions, PasskeyRelyingParty, PasskeyRequestOptions, PasskeyResidentKey,
    PasskeyTransport, PasskeyUser, PasskeyUserVerification,
};
use anyhow::{bail, ensure};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use std::ops::RangeInclusive;
use url::Url;
use webauthn_rs::prelude::{
    AuthenticationResult, CreationChallengeResponse, Credential, Passkey, PasskeyAuthentication,
    PublicKeyCredential, RequestChallengeResponse,
};
use webauthn_rs::{Webauthn, WebauthnBuilder};
use webauthn_rs_proto::{
    AllowCredentials, AttestationConveyancePreference, AuthenticatorSelectionCriteria,
    AuthenticatorTransport, CredProtect, CredentialProtectionPolicy, PubKeyCredParams,
    PublicKeyCredentialCreationOptions, PublicKeyCredentialDescriptor,
    PublicKeyCredentialRequestOptions, RelyingParty, RequestRegistrationExtensions,
    ResidentKeyRequirement, User, UserVerificationPolicy,
};

/// The relying party of the website: its host is the RP id, its origin the only one allowed.
/// A passkey made for one website (the dev domain, localhost) never works on another.
pub fn relying_party(ui_origin: &Url) -> anyhow::Result<Webauthn> {
    let Some(rp_id) = ui_origin.host_str() else {
        anyhow::bail!("uiOrigin has no host");
    };
    Ok(WebauthnBuilder::new(rp_id, ui_origin)?
        .rp_name(SITE_NAME)
        .build()?)
}

/// The lengths of a credential id a registration may have, in bytes: at least the 16 of the
/// WebAuthn spec's minimum, at most its 1023 (Level 3, which says a relying party should
/// refuse a longer one). webauthn-rs accepts up to 4096. A client registering with
/// attestation "none" picks its id freely, and every id of an account goes into each
/// registration start of the account (`excludeCredentials`) and into its stored ceremony, so
/// the bound keeps both small.
pub const CREDENTIAL_ID_LENGTHS: RangeInclusive<usize> = 16..=1023;

/// The options of an assertion for the browser: the `publicKey` member of webauthn-rs's
/// challenge for the passkeys of an account, each with the transports its stored passkey has.
pub(crate) fn login_options(
    challenge: RequestChallengeResponse,
) -> anyhow::Result<PasskeyRequestOptions> {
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
    // An extension would change what the browser does, and is refused instead of dropped.
    ensure!(
        extensions.is_none(),
        "webauthn-rs asked for login extensions the browser options do not carry"
    );
    let allow_credentials = allow_credentials
        .into_iter()
        .map(
            |AllowCredentials {
                 type_,
                 id,
                 transports,
             }| descriptor(&type_, &id, transports),
        )
        .collect::<anyhow::Result<_>>()?;
    Ok(PasskeyRequestOptions {
        challenge: URL_SAFE_NO_PAD.encode(challenge),
        timeout,
        rp_id,
        allow_credentials,
        user_verification: user_verification_of(user_verification),
    })
}

/// The options of a registration for the browser, as webauthn-rs's passkey registration makes
/// them: `residentKey: "discouraged"`. A passkey is only ever asked for by a request that names
/// the account's passkeys (the second step of a login), so no discoverable credential is
/// needed. Asking for one ("preferred": a discoverable credential where the authenticator can
/// make one) sends Chromium on Android down the passkey route of Google Play services, where
/// Brave on Android never shows a dialog: the registration then waits for ever. Measured in
/// Brave on an Android phone with a security key on 2026-12-07 and 2026-12-08, with exactly
/// these options: "preferred" showed no dialog, "discouraged" registered. An error if
/// webauthn-rs made options without a selection or without its `residentKey`.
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
        resident_key: Some(resident_key),
        require_resident_key,
        user_verification,
    }) = authenticator_selection
    else {
        bail!("webauthn-rs made registration options without authenticatorSelection.residentKey");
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
                    .map(|PublicKeyCredentialDescriptor { type_, id, .. }| {
                        descriptor(&type_, &id, None)
                    })
                    .collect::<anyhow::Result<_>>()
            })
            .transpose()?,
        authenticator_selection: PasskeyAuthenticatorSelection {
            resident_key: match resident_key {
                ResidentKeyRequirement::Discouraged => PasskeyResidentKey::Discouraged,
                ResidentKeyRequirement::Preferred => PasskeyResidentKey::Preferred,
                ResidentKeyRequirement::Required => PasskeyResidentKey::Required,
            },
            require_resident_key,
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
        other => bail!("credential type \"{other}\""),
    }
}

/// A credential named in the options ([`PasskeyDescriptor`]), with those of `transports` that
/// a browser knows: webauthn-rs's `Test` and `Unknown` (its name for every transport it does
/// not know) are none of WebAuthn's and are left out.
fn descriptor(
    type_: &str,
    id: &[u8],
    transports: Option<Vec<AuthenticatorTransport>>,
) -> anyhow::Result<PasskeyDescriptor> {
    let known = |transport| match transport {
        AuthenticatorTransport::Usb => Some(PasskeyTransport::Usb),
        AuthenticatorTransport::Nfc => Some(PasskeyTransport::Nfc),
        AuthenticatorTransport::Ble => Some(PasskeyTransport::Ble),
        AuthenticatorTransport::Internal => Some(PasskeyTransport::Internal),
        AuthenticatorTransport::Hybrid => Some(PasskeyTransport::Hybrid),
        AuthenticatorTransport::Test | AuthenticatorTransport::Unknown => None,
    };
    Ok(PasskeyDescriptor {
        type_: credential_type(type_)?,
        id: URL_SAFE_NO_PAD.encode(id),
        transports: transports.map(|transports| transports.into_iter().filter_map(known).collect()),
    })
}

fn user_verification_of(policy: UserVerificationPolicy) -> PasskeyUserVerification {
    match policy {
        UserVerificationPolicy::Required => PasskeyUserVerification::Required,
        UserVerificationPolicy::Preferred => PasskeyUserVerification::Preferred,
        UserVerificationPolicy::Discouraged_DO_NOT_USE => PasskeyUserVerification::Discouraged,
    }
}

/// Checks the browser's answer to an assertion that was started for the account
/// `expected_user` against `stored`, the passkey of that answer as its row is locked now
/// (`store::check_passkey`): the stored passkey as the answer leaves it, or `None` for an
/// answer that is refused (a bad signature, another origin or challenge, no user verification,
/// a counter that went back, a user handle that is not the owner's).
pub(crate) fn accept_answer(
    webauthn: &Webauthn,
    credential: &PublicKeyCredential,
    ceremony_state: &PasskeyAuthentication,
    expected_user: &str,
    stored: StoredPasskey,
) -> Option<Passkey> {
    // The lookup found the account's passkey; checked again here.
    if stored.user_id != expected_user {
        return None;
    }
    // A user handle, if the authenticator sends one, must be the owner's too.
    if let Some(handle) = credential.get_user_unique_id() {
        if Some(handle)
            != stored
                .webauthn_user_id
                .as_ref()
                .map(|uuid| &uuid.as_bytes()[..])
        {
            return None;
        }
    }
    // Checks the credential against the ceremony's list and the signature. The counter it
    // checks is the copy taken at the start; `updated` checks it again against the row locked
    // now.
    let result = webauthn
        .finish_passkey_authentication(credential, ceremony_state)
        .ok()?;
    updated(stored.passkey, &result)
}

/// The stored passkey after a successful assertion, if the assertion was user-verified, is
/// for it, and its signature counter grew past the stored one. `passkey` is the row locked by
/// `store::check_passkey`: the ceremony verified against the copy taken at its start, and an
/// answer that was accepted in between may have moved the counter on since.
fn updated(passkey: Passkey, result: &AuthenticationResult) -> Option<Passkey> {
    let credential = Credential::from(passkey);
    if !result.user_verified() || counter_went_back(credential.counter, result.counter()) {
        return None;
    }
    let mut passkey = Passkey::from(credential);
    passkey.update_credential(result)?;
    Some(passkey)
}

/// WebAuthn's rule (§7.2 step 21, as webauthn-rs applies it to the credential it is given): an
/// authenticator that counts must count up, else it may be a clone. Synced passkeys send 0.
fn counter_went_back(stored: u32, asserted: u32) -> bool {
    (asserted > 0 || stored > 0) && asserted <= stored
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    use serde_json::json;
    use uuid::Uuid;
    use webauthn_authenticator_rs::softpasskey::SoftPasskey;
    use webauthn_authenticator_rs::WebauthnAuthenticator;

    #[test]
    fn the_relying_party_is_the_website() {
        for origin in [
            "https://queer-augsburg.de",
            "https://qa-auth-web.dev.vindelicum.eu",
            "http://localhost:20431",
        ] {
            let url = Url::parse(origin).unwrap();
            let webauthn = relying_party(&url).unwrap();
            let (_, passkey) = software_passkey(&webauthn, &url);
            let (challenge, _) = webauthn.start_passkey_authentication(&[passkey]).unwrap();
            let options = serde_json::to_value(login_options(challenge).unwrap()).unwrap();
            assert_eq!(options["rpId"], url.host_str().unwrap(), "{origin}");
            assert_eq!(options["userVerification"], "required");
            assert!(options.get("mediation").is_none());
        }
    }

    /// The website of the unit tests.
    pub(crate) fn website() -> Url {
        Url::parse("https://queer-augsburg.de").unwrap()
    }

    fn webauthn() -> Webauthn {
        relying_party(&website()).unwrap()
    }

    /// The typed options are, member for member, the JSON webauthn-rs makes: nothing lost and
    /// nothing added but the changes of this module.
    #[test]
    fn the_options_are_webauthn_rs_s_own() {
        let webauthn = webauthn();
        let (_, passkey) = software_passkey(&webauthn, &website());
        let (assertion, _) = webauthn
            .start_passkey_authentication(std::slice::from_ref(&passkey))
            .unwrap();
        let expected = serde_json::to_value(&assertion).unwrap()["publicKey"].clone();
        let typed = serde_json::to_value(login_options(assertion).unwrap()).unwrap();
        assert_eq!(typed, expected);
        assert_eq!(typed["allowCredentials"].as_array().unwrap().len(), 1);
        // The software authenticator's passkey has no transports, as most stored ones.
        assert!(typed["allowCredentials"][0].get("transports").is_none());
        // One that has some: they reach the browser as webauthn-rs names them.
        let reachable = with_transports(
            &passkey,
            vec![
                AuthenticatorTransport::Usb,
                AuthenticatorTransport::Nfc,
                AuthenticatorTransport::Ble,
                AuthenticatorTransport::Internal,
                AuthenticatorTransport::Hybrid,
            ],
        );
        let (assertion, _) = webauthn
            .start_passkey_authentication(&[reachable, passkey.clone()])
            .unwrap();
        let expected = serde_json::to_value(&assertion).unwrap()["publicKey"].clone();
        let typed = serde_json::to_value(login_options(assertion).unwrap()).unwrap();
        assert_eq!(typed, expected);
        assert_eq!(
            typed["allowCredentials"][0]["transports"],
            json!(["usb", "nfc", "ble", "internal", "hybrid"])
        );
        assert!(typed["allowCredentials"][1].get("transports").is_none());

        let (registration, _) = webauthn
            .start_passkey_registration(
                uuid::Uuid::new_v4(),
                "a@b.de",
                "a@b.de",
                Some(vec![passkey.cred_id().clone()]),
            )
            .unwrap();
        let expected = serde_json::to_value(&registration).unwrap()["publicKey"].clone();
        let typed = serde_json::to_value(registration_options(registration).unwrap()).unwrap();
        assert_eq!(typed, expected);
        // No discoverable credential: Brave on Android never answers a request for one.
        assert_eq!(
            typed["authenticatorSelection"],
            serde_json::json!({
                "residentKey": "discouraged",
                "requireResidentKey": false,
                "userVerification": "required"
            })
        );
        assert_eq!(typed["excludeCredentials"].as_array().unwrap().len(), 1);
    }

    /// What webauthn-rs calls `test` and `unknown` is no transport a browser knows: neither
    /// is passed on, and a passkey that has only such ones names none.
    #[test]
    fn transports_no_browser_knows_are_left_out() {
        let webauthn = webauthn();
        let (_, passkey) = software_passkey(&webauthn, &website());
        let mixed = with_transports(
            &passkey,
            vec![
                AuthenticatorTransport::Test,
                AuthenticatorTransport::Nfc,
                AuthenticatorTransport::Unknown,
            ],
        );
        let (_, other) = software_passkey(&webauthn, &website());
        let unknown_only = with_transports(&other, vec![AuthenticatorTransport::Unknown]);
        let (assertion, _) = webauthn
            .start_passkey_authentication(&[mixed, unknown_only])
            .unwrap();
        let typed = serde_json::to_value(login_options(assertion).unwrap()).unwrap();
        assert_eq!(typed["allowCredentials"][0]["transports"], json!(["nfc"]));
        assert_eq!(typed["allowCredentials"][1]["transports"], json!([]));
    }

    /// Options with an extension are an error, not options that silently leave it out.
    #[test]
    fn login_options_with_an_extension_are_refused() {
        let webauthn = webauthn();
        let (_, passkey) = software_passkey(&webauthn, &website());
        let (mut assertion, _) = webauthn.start_passkey_authentication(&[passkey]).unwrap();
        assertion.public_key.extensions =
            Some(webauthn_rs_proto::RequestAuthenticationExtensions {
                appid: None,
                uvm: Some(true),
                hmac_get_secret: None,
            });
        let error = login_options(assertion).unwrap_err();
        assert!(error.to_string().contains("extensions"), "{error}");
    }

    /// Options without a selection, or with one that names no resident key, are an error,
    /// not options that silently leave the choice to the browser.
    #[test]
    fn registration_options_without_a_selection_are_refused() {
        let start = || {
            webauthn()
                .start_passkey_registration(uuid::Uuid::new_v4(), "a@b.de", "a@b.de", None)
                .unwrap()
                .0
        };
        let mut without_selection = start();
        without_selection.public_key.authenticator_selection = None;
        let mut without_resident_key = start();
        without_resident_key
            .public_key
            .authenticator_selection
            .as_mut()
            .unwrap()
            .resident_key = None;
        for registration in [without_selection, without_resident_key] {
            let error = registration_options(registration).unwrap_err();
            assert!(
                error.to_string().contains("authenticatorSelection"),
                "{error}"
            );
        }
    }

    #[test]
    fn a_counter_must_grow_unless_the_authenticator_does_not_count() {
        // Synced passkeys (iCloud, Google) send 0 and never count.
        assert!(!counter_went_back(0, 0));
        assert!(!counter_went_back(0, 1));
        assert!(!counter_went_back(5, 6));
        assert!(counter_went_back(5, 5));
        assert!(counter_went_back(5, 2));
        // A counting authenticator that suddenly sends 0: a clone without its state.
        assert!(counter_went_back(5, 0));
    }

    const ANNA: &str = "anna";

    /// Anna's side of an assertion: the relying party, her authenticator, her passkey as its
    /// row is stored, and her account's user handle.
    struct Anna {
        webauthn: Webauthn,
        key: SoftPasskey,
        passkey: Passkey,
        handle: Uuid,
    }

    impl Anna {
        fn new() -> Self {
            let webauthn = webauthn();
            let (key, passkey) = software_passkey(&webauthn, &website());
            Self {
                webauthn,
                key,
                passkey,
                handle: Uuid::new_v4(),
            }
        }

        /// A ceremony for Anna's passkey: what the browser gets, and what the server keeps.
        fn start(&self) -> (RequestChallengeResponse, PasskeyAuthentication) {
            self.webauthn
                .start_passkey_authentication(std::slice::from_ref(&self.passkey))
                .unwrap()
        }

        /// A ceremony, and the answer of Anna's authenticator to it on the website.
        fn answered(&mut self) -> (PublicKeyCredential, PasskeyAuthentication) {
            let (challenge, ceremony) = self.start();
            let answer = self.key.do_authentication(website(), challenge).unwrap();
            (answer, ceremony)
        }

        /// [`accept_answer`] for Anna's account against `passkey`, her passkey's row as it is
        /// locked when the answer is checked.
        fn check(
            &self,
            answer: &PublicKeyCredential,
            ceremony: &PasskeyAuthentication,
            passkey: &Passkey,
        ) -> Option<Passkey> {
            let stored = StoredPasskey {
                user_id: ANNA.to_string(),
                webauthn_user_id: Some(self.handle),
                passkey: passkey.clone(),
            };
            accept_answer(&self.webauthn, answer, ceremony, ANNA, stored)
        }
    }

    /// The signature counter of a stored passkey.
    pub(crate) fn counter_of(passkey: &Passkey) -> u32 {
        Credential::from(passkey.clone()).counter
    }

    /// `passkey` with its signature counter at `counter`, as an assertion that counted moves it.
    fn with_counter(passkey: &Passkey, counter: u32) -> Passkey {
        let mut credential = Credential::from(passkey.clone());
        credential.counter = counter;
        Passkey::from(credential)
    }

    /// `passkey` with `transports` as the ways to reach its authenticator, as a registration
    /// whose attestation is checked stores them.
    fn with_transports(passkey: &Passkey, transports: Vec<AuthenticatorTransport>) -> Passkey {
        let mut credential = Credential::from(passkey.clone());
        credential.transports = Some(transports);
        Passkey::from(credential)
    }

    /// The flags byte of an answer's authenticator data: user present 0x01, user verified
    /// 0x04.
    fn flags(answer: &PublicKeyCredential) -> u8 {
        let json = serde_json::to_value(answer).unwrap();
        let data = json["response"]["authenticatorData"].as_str().unwrap();
        URL_SAFE_NO_PAD.decode(data).unwrap()[32]
    }

    /// An answer of the account's own passkey to the account's ceremony is taken, and the
    /// stored passkey moves on to the counter of the answer. The same answer is not the
    /// answer of another account.
    #[test]
    fn the_answer_of_the_accounts_passkey_is_taken_with_its_counter() {
        let mut anna = Anna::new();
        assert_eq!(counter_of(&anna.passkey), 0);
        let (answer, ceremony) = anna.answered();
        assert_ne!(flags(&answer) & 0x04, 0, "the user was verified");
        let moved = anna
            .check(&answer, &ceremony, &anna.passkey)
            .expect("the answer is taken");
        assert_eq!(counter_of(&moved), 1);
        assert_eq!(moved.cred_id(), anna.passkey.cred_id());

        // The next answer is Anna's, and so not the answer of another account.
        let (answer, ceremony) = anna.answered();
        assert!(anna.check(&answer, &ceremony, &moved).is_some());
        let stored = StoredPasskey {
            user_id: ANNA.to_string(),
            webauthn_user_id: Some(anna.handle),
            passkey: moved,
        };
        assert!(accept_answer(&anna.webauthn, &answer, &ceremony, "bob", stored).is_none());
    }

    /// The signature counter is checked against the stored passkey as it is when the answer
    /// is checked, not as it was when the ceremony started: a cloned authenticator does not
    /// slip in an answer while another one moved the counter on.
    #[test]
    fn a_counter_raised_during_the_ceremony_is_checked_at_its_end() {
        let mut anna = Anna::new();
        // Started at 0, raised to 1000 before the end.
        let (answer, ceremony) = anna.answered();
        let raised = with_counter(&anna.passkey, 1000);
        assert!(anna.check(&answer, &ceremony, &raised).is_none());
        // The same answer against the passkey as it was at the start is taken: the counter is
        // what refused it.
        assert!(anna.check(&answer, &ceremony, &anna.passkey).is_some());
        // Two ceremonies started together; the answer signed first (lower counter) is checked
        // last, after the other moved the counter past it.
        let (lower, lower_ceremony) = anna.answered();
        let (higher, higher_ceremony) = anna.answered();
        let moved = anna
            .check(&higher, &higher_ceremony, &anna.passkey)
            .expect("the answer is taken");
        assert_eq!(counter_of(&moved), 3);
        assert!(anna.check(&lower, &lower_ceremony, &moved).is_none());
    }

    /// A software authenticator that verifies its user (as a phone with a fingerprint does),
    /// and its passkey as registered with the relying party of `origin`. For every unit test
    /// that needs a stored passkey or an answer to an assertion.
    pub(crate) fn software_passkey(webauthn: &Webauthn, origin: &Url) -> (SoftPasskey, Passkey) {
        let (challenge, state) = webauthn
            .start_passkey_registration(uuid::Uuid::new_v4(), "a@b.de", "a@b.de", None)
            .unwrap();
        let mut authenticator = SoftPasskey::new(true);
        let credential = authenticator
            .do_registration(origin.clone(), challenge)
            .unwrap();
        let passkey = webauthn
            .finish_passkey_registration(&credential, &state)
            .unwrap();
        (authenticator, passkey)
    }
}
