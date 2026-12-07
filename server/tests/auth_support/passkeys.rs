//! The browser's part of a passkey ceremony, with a software authenticator
//! (`webauthn-authenticator-rs` `SoftPasskey`), for the tests of the routes.

use super::{Answer, AuthTest, Call, UI_ORIGIN};
use axum::http::StatusCode;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU32, Ordering};
use url::Url;
use webauthn_authenticator_rs::{
    softpasskey::SoftPasskey, AuthenticatorBackend, WebauthnAuthenticator,
};
use webauthn_rs::prelude::CreationChallengeResponse;

/// A client of its own for every step of the helpers below, so a test's many ceremonies stay
/// below the per-client limit (which `the_passkey_steps_of_a_session_are_rate_limited` checks).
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

/// The flags byte of the authenticator data of a registration's answer: user present 0x01,
/// user verified 0x04.
pub fn flags(answer: &Value) -> u8 {
    use serde_cbor_2::Value as Cbor;
    let object = URL_SAFE_NO_PAD
        .decode(answer["response"]["attestationObject"].as_str().unwrap())
        .unwrap();
    let Cbor::Map(object) = serde_cbor_2::from_slice::<Cbor>(&object).unwrap() else {
        panic!("the attestation object is a map");
    };
    let Some(Cbor::Bytes(data)) = object.get(&Cbor::Text("authData".to_string())) else {
        panic!("the attestation object has authData");
    };
    data[32]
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

/// Stands in for a login that checks a passkey, which no route performs in this commit: the
/// commit of the verify flow replaces it with the real path. What it makes in that login's
/// place: a session of `email` by a mailed link, whose row is then written as a login that
/// proved the account's passkey `name` as its second factor writes it. Returns the cookie's
/// value.
pub async fn session_with_passkey(test: &AuthTest, email: &str, name: &str) -> String {
    let cookie = test.login_by_link(email).await;
    let hash = backend::auth::tokens::parse_token(&cookie).unwrap();
    let marked = sqlx::query(
        "UPDATE sessions s SET second_factor = 'Passkey', second_factor_at = s.created_at, \
         credential_id = c._id FROM webauthn_credentials c \
         WHERE s.token_hash = $1 AND c.user_id = s.user_id AND c.name = $2",
    )
    .bind(&hash[..])
    .bind(name)
    .execute(&test.db.pool)
    .await
    .unwrap()
    .rows_affected();
    assert_eq!(marked, 1, "the account has one passkey {name}");
    cookie
}

/// A registration answer rewritten as a client of its own can send it: attestation "none" (no
/// statement, nothing signed over the credential) and `claimed_id` as the credential id, in
/// the authenticator data and in `id`/`rawId`. The public key stays the authenticator's, so it
/// is the key of the passkey stored under the claimed id (see [`claiming`]).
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
fn claiming(mut answer: Value, claimed_id: &[u8]) -> Value {
    let id = URL_SAFE_NO_PAD.encode(claimed_id);
    answer["id"] = json!(id);
    answer["rawId"] = json!(id);
    answer
}
