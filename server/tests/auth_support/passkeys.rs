//! The browser's part of a passkey ceremony, with a software authenticator
//! (`webauthn-authenticator-rs` `SoftPasskey`), for `auth_passkeys.rs` and `auth_ws.rs`.

use super::{Answer, AuthTest, Call, UI_ORIGIN};
use axum::http::StatusCode;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU32, Ordering};
use url::Url;
use webauthn_authenticator_rs::{
    softpasskey::SoftPasskey, AuthenticatorBackend, WebauthnAuthenticator,
};
use webauthn_rs::prelude::{CreationChallengeResponse, RequestChallengeResponse};

/// A client of its own for every step of the helpers below, so a test's many ceremonies stay
/// below the per-client limit (which `passkey_steps_are_rate_limited` checks).
pub fn next_peer() -> String {
    static NEXT: AtomicU32 = AtomicU32::new(1);
    format!("[2001:db8:{:x}::1]:1", NEXT.fetch_add(1, Ordering::Relaxed))
}

pub fn origin() -> Url {
    Url::parse(UI_ORIGIN).unwrap()
}

/// `SoftPasskey::new(true)` claims user verification, as a phone with a fingerprint does.
pub fn authenticator() -> SoftPasskey {
    SoftPasskey::new(true)
}

/// What the browser hands `startRegistration`, and what it sends back.
pub fn create(authenticator: &mut SoftPasskey, options: &Value) -> Value {
    let challenge: CreationChallengeResponse =
        serde_json::from_value(json!({"publicKey": options})).unwrap();
    let response = authenticator.do_registration(origin(), challenge).unwrap();
    serde_json::to_value(response).unwrap()
}

/// What `startAuthentication` does with `options`. `allow` replaces `allowCredentials` (the
/// software authenticator finds its key only by that list, a phone finds it by itself), and
/// `user_handle` is what a discoverable credential returns (the software authenticator returns
/// none; the field is not signed).
pub fn assert_with(
    authenticator: &mut SoftPasskey,
    options: &Value,
    allow: Option<&Value>,
    user_handle: Option<&str>,
) -> Value {
    let mut options = options.clone();
    if let Some(allow) = allow {
        options["allowCredentials"] = allow.clone();
    }
    let challenge: RequestChallengeResponse =
        serde_json::from_value(json!({"publicKey": options, "mediation": null})).unwrap();
    let response = authenticator
        .do_authentication(origin(), challenge)
        .unwrap();
    let mut response = serde_json::to_value(response).unwrap();
    if let Some(handle) = user_handle {
        response["response"]["userHandle"] = json!(handle);
    }
    response
}

/// [`create`] as a page of `origin` would get it: the authenticator signs `origin` into the
/// client data. A browser does not let a page of another site ask for this relying party,
/// so the browser's checks are left out here; the server must refuse it all the same.
pub fn create_on(authenticator: &mut SoftPasskey, options: &Value, origin: &str) -> Value {
    let challenge: CreationChallengeResponse =
        serde_json::from_value(json!({"publicKey": options})).unwrap();
    let response = authenticator
        .perform_register(Url::parse(origin).unwrap(), challenge.public_key, 60_000)
        .unwrap();
    serde_json::to_value(response).unwrap()
}

/// [`assert_with`] as a page of `origin` would get it ([`create_on`]).
pub fn assert_on(
    authenticator: &mut SoftPasskey,
    options: &Value,
    allow: Option<&Value>,
    user_handle: Option<&str>,
    origin: &str,
) -> Value {
    let mut options = options.clone();
    if let Some(allow) = allow {
        options["allowCredentials"] = allow.clone();
    }
    let challenge: RequestChallengeResponse =
        serde_json::from_value(json!({"publicKey": options, "mediation": null})).unwrap();
    let response = authenticator
        .perform_auth(Url::parse(origin).unwrap(), challenge.public_key, 60_000)
        .unwrap();
    let mut response = serde_json::to_value(response).unwrap();
    if let Some(handle) = user_handle {
        response["response"]["userHandle"] = json!(handle);
    }
    response
}

/// The flags byte of an answer's authenticator data: user present 0x01, user verified 0x04.
pub fn flags(answer: &Value) -> u8 {
    let response = &answer["response"];
    let data = match response["authenticatorData"].as_str() {
        Some(data) => URL_SAFE_NO_PAD.decode(data).unwrap(),
        None => {
            use serde_cbor_2::Value as Cbor;
            let object = URL_SAFE_NO_PAD
                .decode(response["attestationObject"].as_str().unwrap())
                .unwrap();
            let Cbor::Map(object) = serde_cbor_2::from_slice::<Cbor>(&object).unwrap() else {
                panic!("the attestation object is a map");
            };
            let Some(Cbor::Bytes(data)) = object.get(&Cbor::Text("authData".to_string())) else {
                panic!("the attestation object has authData");
            };
            data.clone()
        }
    };
    data[32]
}

/// The `allowCredentials` entry of a credential.
pub fn allow_entry(credential: &Value) -> Value {
    json!([{"type": "public-key", "id": credential["rawId"]}])
}

pub async fn register_start(test: &AuthTest, cookie: &str) -> Answer {
    test.call(
        Call::post("/api/auth/passkey_register_start/", json!({}))
            .cookie(cookie)
            .peer(&next_peer()),
    )
    .await
}

pub async fn register_finish(
    test: &AuthTest,
    cookie: &str,
    ceremony: &str,
    credential: Value,
    name: &str,
) -> Answer {
    test.call(
        Call::post(
            "/api/auth/passkey_register_finish/",
            json!({"ceremony_id": ceremony, "credential": credential, "name": name}),
        )
        .cookie(cookie)
        .peer(&next_peer()),
    )
    .await
}

/// Registers a passkey of `authenticator` for the session; returns the browser's credential.
pub async fn register(
    test: &AuthTest,
    cookie: &str,
    authenticator: &mut SoftPasskey,
    name: &str,
) -> Value {
    let start = register_start(test, cookie).await;
    assert_eq!(start.status, StatusCode::OK, "{}", start.text());
    let start = start.json();
    let credential = create(authenticator, &start["options"]);
    let finish = register_finish(
        test,
        cookie,
        start["ceremony_id"].as_str().unwrap(),
        credential.clone(),
        name,
    )
    .await;
    assert_eq!(finish.status, StatusCode::CREATED, "{}", finish.text());
    credential
}

pub async fn login_start(test: &AuthTest, email: Option<&str>) -> Value {
    let answer = test
        .call(
            Call::post("/api/auth/passkey_login_start/", json!({"email": email}))
                .peer(&next_peer()),
        )
        .await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text());
    answer.json()
}

pub async fn login_finish(test: &AuthTest, ceremony: &Value, credential: Value) -> Answer {
    test.call(
        Call::post(
            "/api/auth/passkey_login_finish/",
            json!({"ceremony_id": ceremony["ceremony_id"], "credential": credential}),
        )
        .peer(&next_peer()),
    )
    .await
}

pub async fn handle_of(test: &AuthTest, email: &str) -> String {
    let handle: uuid::Uuid = test
        .scalar(&format!(
            "SELECT webauthn_user_id FROM users WHERE email = '{email}'"
        ))
        .await;
    URL_SAFE_NO_PAD.encode(handle.as_bytes())
}

/// A registration answer rewritten as a client of its own can send it: attestation "none" (no
/// statement, nothing signed over the credential) and `claimed_id` as the credential id, in
/// the authenticator data and in `id`/`rawId`. The public key stays the authenticator's, so it
/// can sign logins for the claimed id (see [`claiming`]).
pub fn with_claimed_id(response: &Value, claimed_id: &[u8]) -> Value {
    use serde_cbor_2::Value as Cbor;
    let text = |s: &str| Cbor::Text(s.to_string());
    let object = URL_SAFE_NO_PAD
        .decode(response["response"]["attestationObject"].as_str().unwrap())
        .unwrap();
    let Cbor::Map(object) = serde_cbor_2::from_slice::<Cbor>(&object).unwrap() else {
        panic!("the attestation object is a map");
    };
    let Some(Cbor::Bytes(data)) = object.get(&text("authData")) else {
        panic!("the attestation object has authData");
    };
    // rpIdHash (32), flags (1), counter (4), AAGUID (16), id length (2), id, public key, …
    assert_ne!(data[32] & 0x40, 0, "attested credential data present");
    let old_length = usize::from(u16::from_be_bytes([data[53], data[54]]));
    let mut forged = data[..53].to_vec();
    forged.extend_from_slice(&u16::try_from(claimed_id.len()).unwrap().to_be_bytes());
    forged.extend_from_slice(claimed_id);
    forged.extend_from_slice(&data[55 + old_length..]);
    let crafted = Cbor::Map(
        [
            (text("fmt"), text("none")),
            (text("attStmt"), Cbor::Map(Default::default())),
            (text("authData"), Cbor::Bytes(forged)),
        ]
        .into_iter()
        .collect(),
    );
    let mut response = response.clone();
    response["response"]["attestationObject"] =
        json!(URL_SAFE_NO_PAD.encode(serde_cbor_2::to_vec(&crafted).unwrap()));
    claiming(response, claimed_id)
}

/// A browser answer naming `claimed_id` as its credential: the id is not signed, so any client
/// can send any id with its own signature.
pub fn claiming(mut answer: Value, claimed_id: &[u8]) -> Value {
    let id = URL_SAFE_NO_PAD.encode(claimed_id);
    answer["id"] = json!(id);
    answer["rawId"] = json!(id);
    answer
}
