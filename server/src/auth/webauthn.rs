//! The WebAuthn relying party, what the browser gets of a ceremony, and the check of a
//! passkey's answer to an assertion.

use super::store::StoredPasskey;
use super::SITE_NAME;
use crate::types::{
    PasskeyAlgorithm, PasskeyAttestation, PasskeyAuthenticatorSelection, PasskeyCreationOptions,
    PasskeyCredentialProtection, PasskeyCredentialType, PasskeyDescriptor,
    PasskeyRegistrationExtensions, PasskeyRelyingParty, PasskeyRequestOptions, PasskeyResidentKey,
    PasskeyUser, PasskeyUserVerification,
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
    AllowCredentials, AttestationConveyancePreference, AuthenticatorSelectionCriteria, CredProtect,
    CredentialProtectionPolicy, PubKeyCredParams, PublicKeyCredentialCreationOptions,
    PublicKeyCredentialDescriptor, PublicKeyCredentialRequestOptions, RelyingParty,
    RequestRegistrationExtensions, User, UserVerificationPolicy,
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
/// challenge for the passkeys of an account.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "no route asks for a passkey yet; the one that does removes this line"
    )
)]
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

/// The options of a registration for the browser, asking for a discoverable credential where
/// the authenticator can make one. webauthn-rs's passkey registration says
/// `residentKey: "discouraged"`, with which security keys, Windows Hello and some password
/// managers make a credential a browser can offer only for a request that names it. No
/// request of this server needs a discoverable one: "preferred" keeps a login that offers the
/// site's passkeys by itself possible for every passkey registered until then, at the cost of
/// a resident slot on a security key. It changes only the authenticator's choice: webauthn-rs
/// does not check residency when it finishes the registration, and `requireResidentKey` stays
/// `false`, so an authenticator without room for one still registers. An error if webauthn-rs
/// made options without the selection this changes.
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

/// A credential named in the options, without its transports ([`PasskeyDescriptor`]).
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

/// Checks the browser's answer to an assertion that was started for the account
/// `expected_user` against `stored`, the passkey of that answer as its row is locked now
/// (`store::check_passkey`): the stored passkey as the answer leaves it, or `None` for an
/// answer that is refused (a bad signature, another origin or challenge, no user verification,
/// a counter that went back, a user handle that is not the owner's).
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "no route asks for a passkey yet; the one that does removes this line"
    )
)]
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
    use serde_json::{json, Value};
    use uuid::Uuid;
    use webauthn_authenticator_rs::softpasskey::SoftPasskey;
    use webauthn_authenticator_rs::{AuthenticatorBackend, WebauthnAuthenticator};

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
        let mut expected = serde_json::to_value(&assertion).unwrap()["publicKey"].clone();
        for entry in expected["allowCredentials"].as_array_mut().unwrap() {
            entry.as_object_mut().unwrap().remove("transports");
        }
        let typed = serde_json::to_value(login_options(assertion).unwrap()).unwrap();
        assert_eq!(typed, expected);
        assert_eq!(typed["allowCredentials"].as_array().unwrap().len(), 1);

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
    pub(crate) fn with_counter(passkey: &Passkey, counter: u32) -> Passkey {
        let mut credential = Credential::from(passkey.clone());
        credential.counter = counter;
        Passkey::from(credential)
    }

    /// `passkey` stored under the credential id `id`: what a client that registers with
    /// attestation "none" makes of a key of its own and an id of its choice.
    fn with_credential_id(passkey: &Passkey, id: &[u8]) -> Passkey {
        let mut credential = Credential::from(passkey.clone());
        credential.cred_id = id.to_vec();
        Passkey::from(credential)
    }

    /// `answer` with `change` made to its JSON, as a client of its own can send it.
    fn changed(
        answer: &PublicKeyCredential,
        change: impl FnOnce(&mut Value),
    ) -> PublicKeyCredential {
        let mut json = serde_json::to_value(answer).unwrap();
        change(&mut json);
        serde_json::from_value(json).unwrap()
    }

    /// `answer` with the user handle `handle`, as a discoverable credential returns one (the
    /// software authenticator returns none; the field is not signed).
    fn with_handle(answer: &PublicKeyCredential, handle: Uuid) -> PublicKeyCredential {
        changed(answer, |json| {
            json["response"]["userHandle"] = json!(URL_SAFE_NO_PAD.encode(handle.as_bytes()));
        })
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

    /// `@simplewebauthn/browser` 14 sends more than webauthn-rs's own struct: every field of
    /// its `AuthenticationResponseJSON` is accepted.
    #[test]
    fn the_authentication_json_of_simplewebauthn_browser_is_accepted() {
        let mut anna = Anna::new();
        let (answer, ceremony) = anna.answered();
        let answer = serde_json::to_value(&answer).unwrap();
        let authentication = json!({
            "id": answer["id"],
            "rawId": answer["rawId"],
            "response": {
                "clientDataJSON": answer["response"]["clientDataJSON"],
                "authenticatorData": answer["response"]["authenticatorData"],
                "signature": answer["response"]["signature"],
                "userHandle": URL_SAFE_NO_PAD.encode(anna.handle.as_bytes())
            },
            "authenticatorAttachment": "cross-platform",
            "clientExtensionResults": {},
            "type": "public-key"
        });
        let credential: PublicKeyCredential = serde_json::from_value(authentication).unwrap();
        assert!(anna.check(&credential, &ceremony, &anna.passkey).is_some());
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

    /// An answer carries an unsigned user handle if the authenticator sends one; it must be
    /// the owner's. Anna's own passkey with Bob's handle is refused, with her own handle it is
    /// taken.
    #[test]
    fn an_answer_naming_another_users_handle_is_refused() {
        let mut anna = Anna::new();
        let (answer, ceremony) = anna.answered();
        let bobs = with_handle(&answer, Uuid::new_v4());
        assert!(anna.check(&bobs, &ceremony, &anna.passkey).is_none());
        let own = with_handle(&answer, anna.handle);
        assert!(anna.check(&own, &ceremony, &anna.passkey).is_some());
    }

    /// A passkey counts only with user verification. An answer whose authenticator did not
    /// verify the user (no fingerprint, no PIN: the UV flag unset) is refused.
    #[test]
    fn an_answer_without_user_verification_is_refused() {
        use webauthn_rs_proto::UserVerificationPolicy;
        let mut anna = Anna::new();
        let (mut challenge, ceremony) = anna.start();
        challenge.public_key.user_verification = UserVerificationPolicy::Discouraged_DO_NOT_USE;
        let answer = anna.key.do_authentication(website(), challenge).unwrap();
        assert_eq!(flags(&answer) & 0x04, 0, "the user was not verified");
        assert!(anna.check(&answer, &ceremony, &anna.passkey).is_none());
        // The same passkey with verification is taken.
        let (answer, ceremony) = anna.answered();
        assert_ne!(flags(&answer) & 0x04, 0);
        assert!(anna.check(&answer, &ceremony, &anna.passkey).is_some());
    }

    /// The client data names the page the answer was made on. Only the website's own origin
    /// counts: an answer made on a sibling host, on plain http of the website or on another
    /// site is refused, though everything else of it (relying party, challenge, signature) is
    /// right. A browser does not let a page of another site ask for this relying party, so
    /// the browser's checks are left out here (`perform_auth`).
    #[test]
    fn an_answer_made_on_another_origin_is_refused() {
        let mut anna = Anna::new();
        for origin in [
            "https://mm.queer-augsburg.de",
            "http://queer-augsburg.de",
            "https://evil.example",
        ] {
            let (challenge, ceremony) = anna.start();
            let page = Url::parse(origin).unwrap();
            let answer = anna
                .key
                .perform_auth(page, challenge.public_key, 60_000)
                .unwrap();
            assert!(
                anna.check(&answer, &ceremony, &anna.passkey).is_none(),
                "{origin}"
            );
        }
        // On the website itself, the same way of answering is taken.
        let (challenge, ceremony) = anna.start();
        let answer = anna
            .key
            .perform_auth(website(), challenge.public_key, 60_000)
            .unwrap();
        assert!(anna.check(&answer, &ceremony, &anna.passkey).is_some());
    }

    /// An answer counts for the ceremony it was made for, and only signed by the key of the
    /// stored passkey.
    #[test]
    fn an_answer_to_another_ceremony_or_by_another_key_is_refused() {
        let mut anna = Anna::new();
        // A signature for another challenge (replayed from an earlier ceremony).
        let (replayed, _) = anna.answered();
        let (_, second) = anna.start();
        assert!(anna.check(&replayed, &second, &anna.passkey).is_none());
        // Not an answer of a passkey at all.
        let (answer, ceremony) = anna.answered();
        let garbled = changed(&answer, |json| {
            json["response"]["signature"] = json!("AAAA")
        });
        assert!(anna.check(&garbled, &ceremony, &anna.passkey).is_none());

        // A copied credential id. With attestation "none" a client registers any credential
        // id with a key of its own, so Mallory has a passkey under the id of Anna's. Her key
        // (which knows its credential by its own id) signs a ceremony, and the answer is sent
        // as the copy, under Anna's id.
        let (mut mallorys_key, mallorys) = software_passkey(&anna.webauthn, &website());
        let annas_id = anna.passkey.cred_id().to_vec();
        let mallorys_copy = with_credential_id(&mallorys, &annas_id);
        let mut signed_and_copy = |challenge: &RequestChallengeResponse| {
            let mut challenge = serde_json::to_value(challenge).unwrap();
            challenge["publicKey"]["allowCredentials"] = json!([{
                "type": "public-key",
                "id": URL_SAFE_NO_PAD.encode(mallorys.cred_id())
            }]);
            let challenge: RequestChallengeResponse = serde_json::from_value(challenge).unwrap();
            let signed = mallorys_key
                .do_authentication(website(), challenge)
                .unwrap();
            let id = URL_SAFE_NO_PAD.encode(&annas_id);
            let copy = changed(&signed, |json| {
                json["id"] = json!(id);
                json["rawId"] = json!(id);
            });
            (signed, copy)
        };
        // In a ceremony started for Mallory's passkey under that id, the copy is the answer
        // of the stored passkey and is taken: the way of answering is a working one.
        let (challenge, mallorys_ceremony) = anna
            .webauthn
            .start_passkey_authentication(std::slice::from_ref(&mallorys_copy))
            .unwrap();
        let (_, copy) = signed_and_copy(&challenge);
        let stored = StoredPasskey {
            user_id: "mallory".to_string(),
            webauthn_user_id: Some(Uuid::new_v4()),
            passkey: mallorys_copy.clone(),
        };
        let taken = accept_answer(&anna.webauthn, &copy, &mallorys_ceremony, "mallory", stored);
        assert!(taken.is_some());
        // In Anna's ceremony, against Anna's stored passkey, it is refused, also when it
        // names Anna's user handle.
        let (challenge, ceremony) = anna.start();
        let (signed, copy) = signed_and_copy(&challenge);
        assert!(anna.check(&copy, &ceremony, &anna.passkey).is_none());
        let with_annas_handle = with_handle(&copy, anna.handle);
        assert!(anna
            .check(&with_annas_handle, &ceremony, &anna.passkey)
            .is_none());
        // Under its own id it is a credential the ceremony does not name.
        assert!(anna.check(&signed, &ceremony, &mallorys).is_none());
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
