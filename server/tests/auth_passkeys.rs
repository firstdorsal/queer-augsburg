//! Passkeys end to end through the real router, with a software authenticator
//! (`webauthn-authenticator-rs` `SoftPasskey`) in the browser's place: register, list, log in
//! email first and discoverable, and every way a login or registration must fail.

#![forbid(unsafe_code)]

use axum::http::StatusCode;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde_json::{json, Value};

mod auth_support;
mod db_support;
mod drop_guard;
use auth_support::passkeys::{
    allow_entry, assert_on, assert_with, authenticator, create, create_on, flags, handle_of,
    login_finish, login_start, next_peer, register, register_finish, register_start,
};
use auth_support::{until_limited, Answer, AuthTest, Call, PASSKEY_ADDED, PASSKEY_REMOVED};
use webauthn_authenticator_rs::softpasskey::SoftPasskey;

#[tokio::test]
async fn register_list_and_log_in_email_first_and_discoverable() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let cookie = test.login_by_link("anna@example.org").await;
    test.execute("UPDATE users SET capabilities = '{UpdateDocuments}'")
        .await;
    // A member with a name and an institution: neither goes to the authenticator.
    test.execute(
        "INSERT INTO members (user_id, member_type, natural_person, name_passport, name_first, \
         name_last, institution, address_street, address_number, address_zip, address_city, \
         address_country, email, start_time_ms, approved_charter, approved_privacy, above_18, \
         honorary) SELECT _id, 'Active', true, 'Anna Muster', 'Anna', 'Muster', 'Verein', 'S', \
         '1', '86150', 'Augsburg', 'DE', 'kontakt@example.org', 1, true, true, true, false \
         FROM users WHERE email = 'anna@example.org'",
    )
    .await;
    let mut phone = authenticator();
    let start = register_start(&test, &cookie).await.json();
    let options = &start["options"];
    assert_eq!(options["rp"]["id"], "queer-augsburg.de");
    assert_eq!(options["rp"]["name"], "Queer Augsburg");
    // The login email alone names the passkey's user.
    assert_eq!(options["user"]["name"], "anna@example.org");
    assert_eq!(options["user"]["displayName"], "anna@example.org");
    assert_eq!(
        options["authenticatorSelection"]["userVerification"],
        "required"
    );
    // So that the browser can offer it for a login with an empty field.
    assert_eq!(
        options["authenticatorSelection"]["residentKey"],
        "preferred"
    );
    let credential = create(&mut phone, options);
    let finish = register_finish(
        &test,
        &cookie,
        start["ceremony_id"].as_str().unwrap(),
        credential.clone(),
        "  Handy  ",
    )
    .await;
    assert_eq!(finish.status, StatusCode::CREATED);
    let passkey = finish.json()["passkey"].clone();
    assert_eq!(passkey["name"], "Handy");
    assert_eq!(passkey["last_used_at"], Value::Null);
    let mails = test.mails(2);
    assert_eq!(
        mails[1].subject,
        "Neuer Passkey für dein Konto bei Queer Augsburg"
    );
    assert_eq!(mails[1].to, "anna@example.org");
    assert!(mails[1].text.contains("der Passkey „Handy“ hinzugefügt"));

    let list = test
        .call(Call::get("/api/auth/passkeys/").cookie(&cookie))
        .await
        .json();
    assert_eq!(list["passkeys"], json!([passkey]));
    // The second registration excludes the first credential.
    let again = register_start(&test, &cookie).await.json();
    assert_eq!(
        again["options"]["excludeCredentials"][0]["id"],
        credential["rawId"]
    );
    test.call(Call::post("/api/auth/logout/", json!({})).cookie(&cookie))
        .await;

    // Email first: the address's credential is named.
    let start = login_start(&test, Some("ANNA@example.org")).await;
    assert_eq!(
        start["options"]["allowCredentials"],
        allow_entry(&credential)
    );
    let assertion = assert_with(&mut phone, &start["options"], None, None);
    let answer = login_finish(&test, &start, assertion).await;
    assert_eq!(
        (answer.status, answer.text().as_str()),
        (StatusCode::OK, "{}")
    );
    let session_cookie = answer.session_cookie().unwrap();
    let session = test
        .call(Call::get("/api/auth/session/").cookie(&session_cookie))
        .await
        .json();
    assert_eq!(session["method"], "Passkey");
    assert_eq!(session["email"], "anna@example.org");
    let used: Option<i64> = test
        .scalar("SELECT last_used_at FROM webauthn_credentials")
        .await;
    assert!(used.is_some());
    let counter: i64 = test
        .scalar("SELECT (passkey->'cred'->>'counter')::bigint FROM webauthn_credentials")
        .await;
    assert_eq!(counter, 1, "the authenticator's counter is stored");

    // Discoverable: no address, the browser offers the passkey and names its user.
    let start = login_start(&test, None).await;
    assert_eq!(start["options"]["allowCredentials"], json!([]));
    assert!(start["options"].get("mediation").is_none());
    let handle = handle_of(&test, "anna@example.org").await;
    let assertion = assert_with(
        &mut phone,
        &start["options"],
        Some(&allow_entry(&credential)),
        Some(&handle),
    );
    let answer = login_finish(&test, &start, assertion).await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text());
    let own = test
        .call(Call::get("/api/get_own_user/").cookie(&answer.session_cookie().unwrap()))
        .await
        .json();
    assert_eq!(own["_id"], session["user_id"]);
    test.drop().await;
}

/// Every address gets an answer of the same shape: an account's passkeys, or for an address
/// without an account or without passkeys decoy entries of the fixed decoy distribution, all
/// without transports.
#[tokio::test]
async fn every_address_gets_the_same_answer_with_stable_entries() {
    use backend::auth::webauthn::{DECOY_COUNTS, DECOY_LENGTHS};
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let cookie = test.login_by_link("has@example.org").await;
    let credential = register(&test, &cookie, &mut authenticator(), "Handy").await;
    test.login_by_link("none@example.org").await;
    let shape = |value: &Value| -> Value {
        let mut keys: Vec<&String> = value["options"].as_object().unwrap().keys().collect();
        keys.sort();
        let mut entries: Vec<Vec<&String>> = value["options"]["allowCredentials"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| {
                let mut keys: Vec<&String> = entry.as_object().unwrap().keys().collect();
                keys.sort();
                keys
            })
            .collect();
        entries.dedup();
        json!({
            "top": value.as_object().unwrap().keys().collect::<Vec<_>>(),
            "options": keys,
            "entries": entries,
        })
    };
    let lengths = |value: &Value| -> Vec<usize> {
        value["options"]["allowCredentials"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| {
                URL_SAFE_NO_PAD
                    .decode(entry["id"].as_str().unwrap())
                    .unwrap()
                    .len()
            })
            .collect()
    };
    let has = login_start(&test, Some("has@example.org")).await;
    let none = login_start(&test, Some("none@example.org")).await;
    let unknown = login_start(&test, Some("unknown@example.org")).await;
    assert_eq!(shape(&none), shape(&unknown));
    assert_eq!(shape(&has), shape(&unknown));
    assert_eq!(has["options"]["allowCredentials"], allow_entry(&credential));
    for decoy in [&none, &unknown] {
        let lengths = lengths(decoy);
        assert!(
            DECOY_COUNTS
                .entries()
                .iter()
                .any(|(count, _)| *count == lengths.len()),
            "{lengths:?}"
        );
        for length in &lengths {
            assert!(
                DECOY_LENGTHS
                    .entries()
                    .iter()
                    .any(|(value, _)| value == length),
                "{lengths:?}"
            );
        }
    }
    // An account without passkeys is stored like an address without an account: no user, the
    // same state but for the challenge.
    let stored = |answer: &Value| {
        let id = answer["ceremony_id"].as_str().unwrap().to_string();
        let test = &test;
        async move {
            sqlx::query_as::<_, (Option<String>, Value)>(
                "SELECT user_id, state #- '{ast,challenge}' FROM webauthn_ceremonies WHERE _id = $1",
            )
            .bind(id)
            .fetch_one(&test.db.pool)
            .await
            .unwrap()
        }
    };
    let (none_user, none_state) = stored(&none).await;
    assert_eq!((none_user, none_state), stored(&unknown).await);
    assert!(stored(&has).await.0.is_some());
    assert_eq!(
        shape(&has)["entries"],
        json!([["id", "type"]]),
        "no transports"
    );
    // The decoy is stable per address, and differs between addresses.
    let again = login_start(&test, Some(" Unknown@Example.org ")).await;
    assert_eq!(
        again["options"]["allowCredentials"],
        unknown["options"]["allowCredentials"]
    );
    assert_ne!(
        none["options"]["allowCredentials"],
        unknown["options"]["allowCredentials"]
    );
    assert_ne!(again["ceremony_id"], unknown["ceremony_id"]);
    let answer = test
        .call(Call::post(
            "/api/auth/passkey_login_start/",
            json!({"email": "kaputt"}),
        ))
        .await;
    assert_eq!(
        (answer.status, answer.code()),
        (StatusCode::BAD_REQUEST, "invalid_email".to_string())
    );
    test.drop().await;
}

#[tokio::test]
async fn logins_that_must_fail_are_one_answer() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let anna = test.login_by_link("anna@example.org").await;
    let bob = test.login_by_link("bob@example.org").await;
    let mut annas_phone = authenticator();
    let annas = register(&test, &anna, &mut annas_phone, "Anna").await;
    let mut bobs_phone = authenticator();
    register(&test, &bob, &mut bobs_phone, "Bob").await;
    let rejected = |answer: &Answer| {
        assert_eq!(
            (answer.status, answer.code()),
            (StatusCode::UNAUTHORIZED, "passkey_rejected".to_string()),
            "{}",
            answer.text()
        )
    };

    // A decoy ceremony (no account), signed by a real authenticator.
    let start = login_start(&test, Some("unknown@example.org")).await;
    let assertion = assert_with(
        &mut annas_phone,
        &start["options"],
        Some(&allow_entry(&annas)),
        None,
    );
    rejected(&login_finish(&test, &start, assertion).await);
    // An account without passkeys: its list is empty, any credential fails.
    test.login_by_link("ohne@example.org").await;
    let start = login_start(&test, Some("ohne@example.org")).await;
    let assertion = assert_with(
        &mut annas_phone,
        &start["options"],
        Some(&allow_entry(&annas)),
        None,
    );
    rejected(&login_finish(&test, &start, assertion).await);
    // Bob's address, Anna's passkey.
    let start = login_start(&test, Some("bob@example.org")).await;
    let assertion = assert_with(
        &mut annas_phone,
        &start["options"],
        Some(&allow_entry(&annas)),
        None,
    );
    rejected(&login_finish(&test, &start, assertion).await);
    // Discoverable: Anna's passkey claiming to be Bob.
    let start = login_start(&test, None).await;
    let bobs_handle = handle_of(&test, "bob@example.org").await;
    let assertion = assert_with(
        &mut annas_phone,
        &start["options"],
        Some(&allow_entry(&annas)),
        Some(&bobs_handle),
    );
    rejected(&login_finish(&test, &start, assertion).await);
    // Discoverable without a user handle, or with garbage.
    for handle in [None, Some("AAAA")] {
        let start = login_start(&test, None).await;
        let assertion = assert_with(
            &mut annas_phone,
            &start["options"],
            Some(&allow_entry(&annas)),
            handle,
        );
        rejected(&login_finish(&test, &start, assertion).await);
    }
    // A counter that went back: a cloned authenticator.
    test.execute("UPDATE webauthn_credentials SET passkey = jsonb_set(passkey, '{cred,counter}', '1000') WHERE name = 'Anna'").await;
    let start = login_start(&test, Some("anna@example.org")).await;
    let assertion = assert_with(&mut annas_phone, &start["options"], None, None);
    rejected(&login_finish(&test, &start, assertion).await);
    // Not a credential at all.
    let start = login_start(&test, Some("anna@example.org")).await;
    rejected(&login_finish(&test, &start, json!({"id": "x"})).await);
    // A signature for another challenge (replayed from an earlier ceremony).
    let first = login_start(&test, Some("bob@example.org")).await;
    let replayed = assert_with(&mut bobs_phone, &first["options"], None, None);
    let second = login_start(&test, Some("bob@example.org")).await;
    rejected(&login_finish(&test, &second, replayed.clone()).await);
    // The ceremony is gone after one try, whatever its outcome.
    let answer = login_finish(&test, &second, replayed).await;
    assert_eq!(
        (answer.status, answer.code()),
        (StatusCode::BAD_REQUEST, "ceremony_invalid".to_string())
    );
    // Expired.
    let start = login_start(&test, Some("bob@example.org")).await;
    test.execute("UPDATE webauthn_ceremonies SET expires_at = 0")
        .await;
    let assertion = assert_with(&mut bobs_phone, &start["options"], None, None);
    let answer = login_finish(&test, &start, assertion).await;
    assert_eq!(answer.code(), "ceremony_invalid");
    assert_eq!(
        test.scalar::<i64>("SELECT count(*) FROM sessions WHERE method = 'Passkey'")
            .await,
        0
    );
    test.drop().await;
}

#[tokio::test]
async fn registrations_belong_to_their_session_and_are_limited() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let here = test.login_by_link("anna@example.org").await;
    let there = test.login_by_link("anna@example.org").await;
    let mut phone = authenticator();
    let answer = test
        .call(Call::post("/api/auth/passkey_register_start/", json!({})))
        .await;
    assert_eq!(
        (answer.status, answer.code()),
        (StatusCode::UNAUTHORIZED, "no_session".to_string())
    );
    let answer = test.call(Call::get("/api/auth/passkeys/")).await;
    assert_eq!(answer.code(), "no_session");

    // Started in one session, finished in another: refused, and still there for its own.
    let start = register_start(&test, &here).await.json();
    let ceremony = start["ceremony_id"].as_str().unwrap();
    let credential = create(&mut phone, &start["options"]);
    let answer = register_finish(&test, &there, ceremony, credential.clone(), "Handy").await;
    assert_eq!(
        (answer.status, answer.code()),
        (StatusCode::BAD_REQUEST, "ceremony_invalid".to_string())
    );
    // A bad name does not use the ceremony up.
    for name in ["", "  ", &"x".repeat(65), "a\nb"] {
        let answer = register_finish(&test, &here, ceremony, credential.clone(), name).await;
        assert_eq!(
            (answer.status, answer.code()),
            (StatusCode::BAD_REQUEST, "invalid_name".to_string()),
            "{name:?}"
        );
    }
    // The same credential id stored for this user already: 409, and the ceremony is used up.
    let raw_id = URL_SAFE_NO_PAD
        .decode(credential["rawId"].as_str().unwrap())
        .unwrap();
    let anna: String = test
        .scalar("SELECT _id FROM users WHERE email = 'anna@example.org'")
        .await;
    sqlx::query(
        "INSERT INTO webauthn_credentials (_id, user_id, credential_id, passkey, name, created_at) \
         VALUES ('copy', $1, $2, '{}', 'Kopie', 0)",
    )
    .bind(&anna)
    .bind(&raw_id)
    .execute(&test.db.pool)
    .await
    .unwrap();
    let answer = register_finish(&test, &here, ceremony, credential.clone(), "Handy").await;
    assert_eq!(
        (answer.status, answer.code()),
        (StatusCode::CONFLICT, "passkey_exists".to_string())
    );
    let answer = register_finish(&test, &here, ceremony, credential.clone(), "Handy").await;
    assert_eq!(answer.code(), "ceremony_invalid");
    test.execute("DELETE FROM webauthn_credentials").await;
    // The same credential id stored for another user: no clash (ids are unique per user, and
    // a refusal would tell whose ids exist), so this user's registration is stored.
    test.execute("INSERT INTO users (_id) VALUES ('someone')")
        .await;
    let start = register_start(&test, &here).await.json();
    let credential = create(&mut phone, &start["options"]);
    let raw_id = URL_SAFE_NO_PAD
        .decode(credential["rawId"].as_str().unwrap())
        .unwrap();
    sqlx::query(
        "INSERT INTO webauthn_credentials (_id, user_id, credential_id, passkey, name, created_at) \
         VALUES ('copy', 'someone', $1, '{}', 'Kopie', 0)",
    )
    .bind(&raw_id)
    .execute(&test.db.pool)
    .await
    .unwrap();
    let answer = register_finish(
        &test,
        &here,
        start["ceremony_id"].as_str().unwrap(),
        credential,
        "Handy",
    )
    .await;
    assert_eq!(answer.status, StatusCode::CREATED, "{}", answer.text());
    let owners: Vec<String> = sqlx::query_scalar(
        "SELECT user_id FROM webauthn_credentials WHERE credential_id = $1 ORDER BY user_id",
    )
    .bind(&raw_id)
    .fetch_all(&test.db.pool)
    .await
    .unwrap();
    let mut expected = vec![anna.clone(), "someone".to_string()];
    expected.sort();
    assert_eq!(owners, expected);
    test.execute("DELETE FROM webauthn_credentials").await;
    // A forged attestation: refused.
    let start = register_start(&test, &here).await.json();
    let mut forged = create(&mut phone, &start["options"]);
    forged["response"]["clientDataJSON"] =
        json!(URL_SAFE_NO_PAD.encode(b"{\"type\":\"webauthn.create\"}"));
    let answer = register_finish(
        &test,
        &here,
        start["ceremony_id"].as_str().unwrap(),
        forged,
        "Handy",
    )
    .await;
    assert_eq!(
        (answer.status, answer.code()),
        (StatusCode::UNAUTHORIZED, "passkey_rejected".to_string())
    );

    // At 20 the start refuses, and so does a finish of a ceremony started at 19.
    let user: String = test
        .scalar("SELECT _id FROM users WHERE email = 'anna@example.org'")
        .await;
    for i in 0..19 {
        sqlx::query(
            "INSERT INTO webauthn_credentials (_id, user_id, credential_id, passkey, name, created_at) \
             VALUES ($1, $2, $3, '{}', 'alt', 0)",
        )
        .bind(format!("fill{i}"))
        .bind(&user)
        .bind(vec![i as u8; 16])
        .execute(&test.db.pool)
        .await
        .unwrap();
    }
    let start = register_start(&test, &here).await.json();
    let nineteenth = create(&mut phone, &start["options"]);
    register(&test, &there, &mut phone, "Nummer 20").await;
    let answer = register_finish(
        &test,
        &here,
        start["ceremony_id"].as_str().unwrap(),
        nineteenth,
        "21",
    )
    .await;
    assert_eq!(
        (answer.status, answer.code()),
        (StatusCode::CONFLICT, "too_many_passkeys".to_string())
    );
    let answer = register_start(&test, &here).await;
    assert_eq!(
        (answer.status, answer.code()),
        (StatusCode::CONFLICT, "too_many_passkeys".to_string())
    );
    test.drop().await;
}

#[tokio::test]
async fn rename_and_delete_only_ones_own() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let anna = test.login_by_link("anna@example.org").await;
    let bob = test.login_by_link("bob@example.org").await;
    let mut phone = authenticator();
    register(&test, &anna, &mut phone, "Handy").await;
    let list = test
        .call(Call::get("/api/auth/passkeys/").cookie(&anna))
        .await
        .json();
    let id = list["passkeys"][0]["id"].as_str().unwrap().to_string();
    for call in [
        Call::post(
            "/api/auth/passkey_rename/",
            json!({"id": id, "name": "fremd"}),
        )
        .cookie(&bob),
        Call::post("/api/auth/passkey_delete/", json!({"id": id})).cookie(&bob),
        Call::post(
            "/api/auth/passkey_rename/",
            json!({"id": "unknown", "name": "x"}),
        )
        .cookie(&anna),
    ] {
        let answer = test.call(call).await;
        assert_eq!(
            (answer.status, answer.code()),
            (StatusCode::NOT_FOUND, "not_found".to_string())
        );
    }
    let answer = test
        .call(
            Call::post("/api/auth/passkey_rename/", json!({"id": id, "name": "\t"})).cookie(&anna),
        )
        .await;
    assert_eq!(answer.code(), "invalid_name");
    let answer = test
        .call(
            Call::post(
                "/api/auth/passkey_rename/",
                json!({"id": id, "name": " Laptop "}),
            )
            .cookie(&anna),
        )
        .await;
    assert_eq!(answer.json()["passkey"]["name"], "Laptop");
    let answer = test
        .call(Call::post(
            "/api/auth/passkey_rename/",
            json!({"id": id, "name": "x"}),
        ))
        .await;
    assert_eq!(answer.code(), "no_session");
    let answer = test
        .call(Call::post("/api/auth/passkey_delete/", json!({"id": id})).cookie(&anna))
        .await;
    assert_eq!(answer.status, StatusCode::NO_CONTENT);
    // Mails: one added at once; the removal within ten minutes of it waits for the
    // housekeeping.
    test.mails_to("anna@example.org", PASSKEY_ADDED, 1);
    let removed = test
        .notices_when_due("anna@example.org", PASSKEY_REMOVED)
        .await;
    assert!(removed.text.contains("der Passkey „Laptop“ entfernt"));
    let answer = test
        .call(Call::post("/api/auth/passkey_delete/", json!({"id": id})).cookie(&anna))
        .await;
    assert_eq!(answer.code(), "not_found");
    test.drop().await;
}

/// Every passkey step of a session (registering, renaming, deleting) is limited per client
/// with `Retry-After`, like the steps of a login.
#[tokio::test]
async fn the_passkey_steps_of_a_session_are_rate_limited() {
    let Some((test, _clock)) = AuthTest::with_stopped_limits().await else {
        return;
    };
    let anna = test.login_by_link("anna@example.org").await;
    for (index, (route, body, unlimited)) in [
        (
            "/api/auth/passkey_delete/",
            json!({"id": "unknown"}),
            StatusCode::NOT_FOUND,
        ),
        (
            "/api/auth/passkey_rename/",
            json!({"id": "unknown", "name": "x"}),
            StatusCode::NOT_FOUND,
        ),
        (
            "/api/auth/passkey_register_start/",
            json!({}),
            StatusCode::OK,
        ),
        (
            "/api/auth/passkey_register_finish/",
            json!({"ceremony_id": "x", "name": "n", "credential": {}}),
            StatusCode::BAD_REQUEST,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        // A client of its own for each route.
        let peer = format!("198.51.100.{}:1", 50 + index);
        let mut statuses = Vec::new();
        for _ in 0..30 {
            let answer = test
                .call(Call::post(route, body.clone()).cookie(&anna).peer(&peer))
                .await;
            if answer.status == StatusCode::TOO_MANY_REQUESTS {
                assert_eq!(answer.code(), "rate_limited");
                let wait: u64 = answer.headers["retry-after"]
                    .to_str()
                    .unwrap()
                    .parse()
                    .unwrap();
                assert!(wait >= 1);
            }
            statuses.push(answer.status);
        }
        let allowed = auth_support::limits().passkey_steps_per_minute.get() as usize;
        assert!(
            statuses[..allowed]
                .iter()
                .all(|status| *status == unlimited),
            "{route}: {statuses:?}"
        );
        assert!(
            statuses[allowed..]
                .iter()
                .all(|status| *status == StatusCode::TOO_MANY_REQUESTS),
            "{route}: {statuses:?}"
        );
    }
    test.drop().await;
}

/// `@simplewebauthn/browser` 14 sends more than webauthn-rs's own structs: every field of its
/// `RegistrationResponseJSON` and `AuthenticationResponseJSON` must be accepted.
#[tokio::test]
async fn the_json_of_simplewebauthn_browser_is_accepted() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let cookie = test.login_by_link("anna@example.org").await;
    let mut phone = authenticator();
    let start = register_start(&test, &cookie).await.json();
    let created = create(&mut phone, &start["options"]);
    let registration = json!({
        "id": created["id"],
        "rawId": created["rawId"],
        "response": {
            "clientDataJSON": created["response"]["clientDataJSON"],
            "attestationObject": created["response"]["attestationObject"],
            "authenticatorData": "SZYN5YgOjGh0NBcPZHZgW4_krrmihjLHmVzzuoMdl2NFAAAAAA",
            "transports": ["internal", "hybrid", "smart-card"],
            "publicKeyAlgorithm": -7,
            "publicKey": "MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAE"
        },
        "authenticatorAttachment": "platform",
        "clientExtensionResults": {"credProps": {"rk": true}},
        "type": "public-key"
    });
    let answer = register_finish(
        &test,
        &cookie,
        start["ceremony_id"].as_str().unwrap(),
        registration,
        "Handy",
    )
    .await;
    assert_eq!(answer.status, StatusCode::CREATED, "{}", answer.text());

    let start = login_start(&test, Some("anna@example.org")).await;
    let asserted = assert_with(&mut phone, &start["options"], None, None);
    let authentication = json!({
        "id": asserted["id"],
        "rawId": asserted["rawId"],
        "response": {
            "clientDataJSON": asserted["response"]["clientDataJSON"],
            "authenticatorData": asserted["response"]["authenticatorData"],
            "signature": asserted["response"]["signature"],
            "userHandle": handle_of(&test, "anna@example.org").await
        },
        "authenticatorAttachment": "cross-platform",
        "clientExtensionResults": {},
        "type": "public-key"
    });
    let answer = login_finish(&test, &start, authentication).await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text());
    test.drop().await;
}

/// An email-first start, and a finish that is refused, answer no earlier than the fixed time
/// after the request came, whatever the address has: an account with passkeys (whose passkeys
/// are read, go into the ceremony and are locked and checked at the finish), an account
/// without, no account. The finish is the cheapest wrong answer there is: the named id and
/// nothing valid. On the real clock; without the wait each answer takes a few milliseconds.
#[tokio::test]
async fn email_first_answers_take_their_fixed_time_whatever_the_address_has() {
    use backend::auth::EMAIL_FIRST_ANSWER_TIME;
    use std::time::Instant;
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let cookie = test.login_by_link("has@example.org").await;
    for name in ["Handy", "Laptop", "Schlüssel"] {
        register(&test, &cookie, &mut authenticator(), name).await;
    }
    test.login_by_link("none@example.org").await;
    for address in ["has@example.org", "none@example.org", "unknown@example.org"] {
        let call = Call::post("/api/auth/passkey_login_start/", json!({"email": address}))
            .peer(&next_peer());
        let router = test.router();
        let came = Instant::now();
        let answer = call.send(router).await;
        let took = came.elapsed();
        assert_eq!(answer.status, StatusCode::OK, "{}", answer.text());
        assert!(
            took >= EMAIL_FIRST_ANSWER_TIME,
            "start for {address}: {took:?}"
        );

        let start = answer.json();
        let named = start["options"]["allowCredentials"][0]["id"].clone();
        let credential = json!({
            "id": named, "rawId": named, "type": "public-key", "extensions": {},
            "response": {"authenticatorData": "AAAA", "clientDataJSON": "AAAA",
                "signature": "AAAA", "userHandle": null},
        });
        let call = Call::post(
            "/api/auth/passkey_login_finish/",
            json!({"ceremony_id": start["ceremony_id"], "credential": credential}),
        )
        .peer(&next_peer());
        let router = test.router();
        let came = Instant::now();
        let answer = call.send(router).await;
        let took = came.elapsed();
        assert_eq!(
            (answer.status, answer.code()),
            (StatusCode::UNAUTHORIZED, "passkey_rejected".to_string())
        );
        assert!(
            took >= EMAIL_FIRST_ANSWER_TIME,
            "finish for {address}: {took:?}"
        );
    }
    // A ceremony nobody started is refused no faster.
    let call = Call::post(
        "/api/auth/passkey_login_finish/",
        json!({"ceremony_id": "x", "credential": {}}),
    )
    .peer(&next_peer());
    let router = test.router();
    let came = Instant::now();
    let answer = call.send(router).await;
    let took = came.elapsed();
    assert_eq!(answer.code(), "ceremony_invalid");
    assert!(took >= EMAIL_FIRST_ANSWER_TIME, "{took:?}");
    test.drop().await;
}

#[tokio::test]
async fn passkey_steps_are_rate_limited() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    until_limited(&test, 20, |i| {
        if i % 2 == 0 {
            Call::post("/api/auth/passkey_login_start/", json!({"email": null}))
                .peer("198.51.100.1:1")
        } else {
            Call::post(
                "/api/auth/passkey_login_finish/",
                json!({"ceremony_id": "x", "credential": {}}),
            )
            .peer("198.51.100.1:1")
        }
    })
    .await;
    let answer = test
        .call(
            Call::post(
                "/api/auth/passkey_login_finish/",
                json!({"ceremony_id": "x", "credential": {}}),
            )
            .peer("198.51.100.2:1"),
        )
        .await;
    assert_eq!(answer.code(), "ceremony_invalid");
    test.drop().await;
}

/// The `allowCredentials` of an email-first start for each address.
async fn allowed_for(test: &AuthTest, addresses: &[String]) -> Vec<Value> {
    let mut allowed = Vec::new();
    for address in addresses {
        allowed.push(login_start(test, Some(address)).await["options"]["allowCredentials"].clone());
    }
    allowed
}

/// No passkey anyone stores moves a decoy: neither one registered through the server (with
/// attestation "none" a logged-in client picks its credential ids, here 19 of an unusual
/// length) nor one written by SQL, also not after the minute's housekeeping. A decoy that
/// moved while the members' answers stay would tell the two apart.
#[tokio::test]
async fn no_stored_passkey_moves_a_decoy() {
    use auth_support::passkeys::with_claimed_id;
    use backend::auth::housekeeping::every_minute;
    use backend::auth::now_ms;
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let members: Vec<String> = (0..5).map(|i| format!("m{i}@example.org")).collect();
    for member in &members {
        let cookie = test.login_by_link(member).await;
        register(&test, &cookie, &mut authenticator(), "Handy").await;
    }
    let strangers: Vec<String> = (0..40).map(|i| format!("x{i}@example.org")).collect();
    let members_before = allowed_for(&test, &members).await;
    let strangers_before = allowed_for(&test, &strangers).await;

    let prober = test.login_by_link("prober@example.org").await;
    let mut key = authenticator();
    for i in 0..19u8 {
        let start = register_start(&test, &prober).await.json();
        let created = create(&mut key, &start["options"]);
        let answer = register_finish(
            &test,
            &prober,
            start["ceremony_id"].as_str().unwrap(),
            with_claimed_id(&created, &[i; 1000]),
            "Sonde",
        )
        .await;
        assert_eq!(answer.status, StatusCode::CREATED, "{}", answer.text());
    }
    let prober_id: String = test
        .scalar("SELECT _id FROM users WHERE email = 'prober@example.org'")
        .await;
    sqlx::query(
        "INSERT INTO webauthn_credentials (_id, user_id, credential_id, passkey, name, created_at) \
         VALUES ('sql', $1, $2, '{}', 'x', 0)",
    )
    .bind(&prober_id)
    .bind(vec![7u8; 17])
    .execute(&test.db.pool)
    .await
    .unwrap();
    every_minute(&test.db, &test.state.auth, now_ms())
        .await
        .unwrap()
        .finished()
        .await;

    assert_eq!(allowed_for(&test, &strangers).await, strangers_before);
    assert_eq!(allowed_for(&test, &members).await, members_before);
    test.drop().await;
}

/// A registration stores a credential id of 16 to 1023 bytes only: a shorter or longer one,
/// which a client with attestation "none" can claim, is `passkey_rejected` with nothing stored,
/// and its ceremony is used up.
#[tokio::test]
async fn credential_ids_outside_16_to_1023_bytes_are_refused() {
    use auth_support::passkeys::with_claimed_id;
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let cookie = test.login_by_link("anna@example.org").await;
    let mut key = authenticator();
    for (length, stored) in [(15, false), (1024, false), (16, true), (1023, true)] {
        let start = register_start(&test, &cookie).await.json();
        let ceremony = start["ceremony_id"].as_str().unwrap();
        let credential = with_claimed_id(&create(&mut key, &start["options"]), &vec![1u8; length]);
        let answer =
            register_finish(&test, &cookie, ceremony, credential.clone(), "Schlüssel").await;
        let rows: i64 = test
            .scalar(&format!(
                "SELECT count(*) FROM webauthn_credentials WHERE octet_length(credential_id) = {length}"
            ))
            .await;
        if stored {
            assert_eq!(
                answer.status,
                StatusCode::CREATED,
                "{length}: {}",
                answer.text()
            );
            assert_eq!(rows, 1, "{length}");
        } else {
            assert_eq!(
                (answer.status, answer.code()),
                (StatusCode::UNAUTHORIZED, "passkey_rejected".to_string()),
                "{length}"
            );
            assert_eq!(rows, 0, "{length}");
            let again = register_finish(&test, &cookie, ceremony, credential, "Schlüssel").await;
            assert_eq!(again.code(), "ceremony_invalid", "{length}");
        }
    }
    test.drop().await;
}

/// The largest email-first start: an account with the most passkeys, each with the longest
/// credential id a registration stores. What its ceremony row and its answer take is the bound
/// the ceremony purge is sized by (`DB::purge_ceremonies`).
#[tokio::test]
async fn the_largest_email_first_start_stays_within_its_bound() {
    use auth_support::passkeys::with_claimed_id;
    use backend::auth::MAX_PASSKEYS;
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let cookie = test.login_by_link("anna@example.org").await;
    let mut key = authenticator();
    for _ in 0..MAX_PASSKEYS {
        let start = register_start(&test, &cookie).await.json();
        // Random, as an authenticator's are: the database compresses a repeated byte away.
        let id: Vec<u8> = (0..1023).map(|_| rand::random::<u8>()).collect();
        let credential = with_claimed_id(&create(&mut key, &start["options"]), &id);
        let answer = register_finish(
            &test,
            &cookie,
            start["ceremony_id"].as_str().unwrap(),
            credential,
            "Schlüssel",
        )
        .await;
        assert_eq!(answer.status, StatusCode::CREATED, "{}", answer.text());
    }
    let answer = test
        .call(
            Call::post(
                "/api/auth/passkey_login_start/",
                json!({"email": "anna@example.org"}),
            )
            .peer(&next_peer()),
        )
        .await;
    assert_eq!(answer.status, StatusCode::OK);
    let start = answer.json();
    assert_eq!(
        start["options"]["allowCredentials"]
            .as_array()
            .unwrap()
            .len(),
        MAX_PASSKEYS as usize
    );
    let stored: i32 = test
        .scalar(&format!(
            "SELECT pg_column_size(state) FROM webauthn_ceremonies WHERE _id = '{}'",
            start["ceremony_id"].as_str().unwrap()
        ))
        .await;
    assert!(stored <= 41_000, "{stored} bytes stored");
    assert!(
        answer.body.len() <= 30_000,
        "{} bytes answered",
        answer.body.len()
    );
    test.drop().await;
}

/// The signature counter is checked against the stored passkey as it is when the login ends, not as
/// it was when the ceremony started: a cloned authenticator cannot slip in a login while another
/// one moved the counter on. Both login paths.
#[tokio::test]
async fn a_counter_raised_during_the_ceremony_is_checked_at_its_end() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let cookie = test.login_by_link("anna@example.org").await;
    let mut key = authenticator();
    let credential = register(&test, &cookie, &mut key, "Schlüssel").await;
    let set_counter = |value: u32| {
        let sql = format!(
            "UPDATE webauthn_credentials SET passkey = jsonb_set(passkey, '{{cred,counter}}', '{value}')"
        );
        let test = &test;
        async move { test.execute(&sql).await }
    };
    let rejected = |answer: Answer| {
        assert_eq!(
            (answer.status, answer.code()),
            (StatusCode::UNAUTHORIZED, "passkey_rejected".to_string()),
            "{}",
            answer.text()
        )
    };
    // Email first: started at 0, raised to 1000 before the end.
    let start = login_start(&test, Some("anna@example.org")).await;
    let assertion = assert_with(&mut key, &start["options"], None, None);
    set_counter(1000).await;
    rejected(login_finish(&test, &start, assertion).await);
    // Discoverable, the same.
    set_counter(0).await;
    let handle = handle_of(&test, "anna@example.org").await;
    let start = login_start(&test, None).await;
    let assertion = assert_with(
        &mut key,
        &start["options"],
        Some(&allow_entry(&credential)),
        Some(&handle),
    );
    set_counter(1000).await;
    rejected(login_finish(&test, &start, assertion).await);
    // Two email-first ceremonies started together; the one signed first (lower counter) is
    // finished last, after the other moved the counter past it.
    set_counter(0).await;
    let first = login_start(&test, Some("anna@example.org")).await;
    let second = login_start(&test, Some("anna@example.org")).await;
    let lower = assert_with(&mut key, &second["options"], None, None);
    let higher = assert_with(&mut key, &first["options"], None, None);
    let answer = login_finish(&test, &first, higher).await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text());
    rejected(login_finish(&test, &second, lower).await);
    assert_eq!(
        test.scalar::<i64>("SELECT count(*) FROM sessions WHERE method = 'Passkey'")
            .await,
        1
    );
    test.drop().await;
}

/// A new passkey outlives every session, so adding one needs a login of the last 15 minutes, at the
/// start and for the ceremony at its end.
#[tokio::test]
async fn adding_a_passkey_needs_a_recent_login() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let cookie = test.login_by_link("anna@example.org").await;
    let age_login = |minutes: i64| {
        let sql = format!("UPDATE sessions SET created_at = created_at - {minutes} * 60000");
        let test = &test;
        async move { test.execute(&sql).await }
    };
    let recent_login_left = |cookie: &str| {
        let call = Call::get("/api/auth/session/").cookie(cookie);
        let test = &test;
        async move {
            test.call(call).await.json()["recent_login_left_ms"]
                .as_i64()
                .unwrap()
        }
    };
    let mut phone = authenticator();
    // 14 minutes after the login: still fine, and the session says for about a minute more
    // (by the server's clock, so the page needs none of its own).
    age_login(14).await;
    let left = recent_login_left(&cookie).await;
    assert!((50_000..=60_000).contains(&left), "{left}");
    let start = register_start(&test, &cookie).await;
    assert_eq!(start.status, StatusCode::OK, "{}", start.text());
    // Two minutes pass: the login is 16 minutes old at the end, but the ceremony was started
    // 14 minutes after it, which is what counts.
    age_login(2).await;
    test.execute("UPDATE webauthn_ceremonies SET created_at = created_at - 2 * 60000")
        .await;
    let start = start.json();
    let credential = create(&mut phone, &start["options"]);
    let answer = register_finish(
        &test,
        &cookie,
        start["ceremony_id"].as_str().unwrap(),
        credential,
        "Handy",
    )
    .await;
    assert_eq!(answer.status, StatusCode::CREATED, "{}", answer.text());
    // Now 16 minutes: refused at the start…
    assert_eq!(recent_login_left(&cookie).await, 0);
    let answer = register_start(&test, &cookie).await;
    assert_eq!(
        (answer.status, answer.code()),
        (StatusCode::FORBIDDEN, "reauth_required".to_string())
    );
    // …and a ceremony started in time, whose login is then set further back, at the end.
    let fresh = test.login_by_link("anna@example.org").await;
    let start = register_start(&test, &fresh).await.json();
    age_login(16).await;
    let credential = create(&mut authenticator(), &start["options"]);
    let answer = register_finish(
        &test,
        &fresh,
        start["ceremony_id"].as_str().unwrap(),
        credential,
        "Laptop",
    )
    .await;
    assert_eq!(
        (answer.status, answer.code()),
        (StatusCode::FORBIDDEN, "reauth_required".to_string())
    );
    // A passkey login is a fresh login too.
    let start = login_start(&test, Some("anna@example.org")).await;
    let assertion = assert_with(&mut phone, &start["options"], None, None);
    let answer = login_finish(&test, &start, assertion).await;
    let by_passkey = answer.session_cookie().unwrap();
    assert_eq!(
        register_start(&test, &by_passkey).await.status,
        StatusCode::OK
    );
    assert_eq!(
        test.scalar::<i64>("SELECT count(*) FROM webauthn_credentials")
            .await,
        1
    );
    test.drop().await;
}

/// An email-first assertion carries an unsigned user handle if the authenticator sends one; it
/// must be the owner's. Anna's own passkey with Bob's handle is refused, with her own handle it
/// logs her in.
#[tokio::test]
async fn an_email_first_login_naming_another_users_handle_is_refused() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let anna = test.login_by_link("anna@example.org").await;
    let bob = test.login_by_link("bob@example.org").await;
    let mut annas_phone = authenticator();
    register(&test, &anna, &mut annas_phone, "Anna").await;
    register(&test, &bob, &mut authenticator(), "Bob").await;
    let bobs_handle = handle_of(&test, "bob@example.org").await;
    let start = login_start(&test, Some("anna@example.org")).await;
    let assertion = assert_with(
        &mut annas_phone,
        &start["options"],
        None,
        Some(&bobs_handle),
    );
    let answer = login_finish(&test, &start, assertion).await;
    assert_eq!(answer.status, StatusCode::UNAUTHORIZED, "{}", answer.text());
    assert_eq!(answer.code(), "passkey_rejected");
    let annas_handle = handle_of(&test, "anna@example.org").await;
    let start = login_start(&test, Some("anna@example.org")).await;
    let assertion = assert_with(
        &mut annas_phone,
        &start["options"],
        None,
        Some(&annas_handle),
    );
    let answer = login_finish(&test, &start, assertion).await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text());
    assert_eq!(
        test.scalar::<i64>("SELECT count(*) FROM sessions WHERE method = 'Passkey'")
            .await,
        1
    );
    test.drop().await;
}

/// The finish of a decoy ceremony looks the credential up like any other, with the same
/// statement and its row lock. It finds nothing: no user owns a decoy's credential (what it
/// then does less than a real finish, the fixed answer time hides). With the table locked
/// against row locks by another transaction, the decoy finish waits for it, as a real one
/// does; it is refused once the lock is gone.
#[tokio::test]
async fn a_decoy_finish_looks_the_credential_up_like_a_real_one() {
    use sqlx::Connection;
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let anna = test.login_by_link("anna@example.org").await;
    let mut annas_phone = authenticator();
    let annas = register(&test, &anna, &mut annas_phone, "Anna").await;
    for decoy in ["unknown@example.org", "ohne@example.org"] {
        if decoy == "ohne@example.org" {
            test.login_by_link(decoy).await;
        }
        let start = login_start(&test, Some(decoy)).await;
        let assertion = assert_with(
            &mut annas_phone,
            &start["options"],
            Some(&allow_entry(&annas)),
            None,
        );
        let mut holder = test.schema.connection().await;
        let mut tx = holder.begin().await.unwrap();
        sqlx::query("LOCK TABLE webauthn_credentials IN EXCLUSIVE MODE")
            .execute(&mut *tx)
            .await
            .unwrap();
        let finish = {
            let router = test.router();
            let call = auth_support::Call::post(
                "/api/auth/passkey_login_finish/",
                json!({"ceremony_id": start["ceremony_id"], "credential": assertion}),
            )
            .peer(&next_peer());
            tokio::spawn(async move { call.send(router).await })
        };
        let started = std::time::Instant::now();
        loop {
            let waiting: i64 = test
                .scalar(&format!(
                    "SELECT count(*) FROM pg_stat_activity WHERE application_name = '{}' \
                     AND wait_event_type = 'Lock'",
                    test.schema.name
                ))
                .await;
            if waiting == 1 {
                break;
            }
            assert!(
                !finish.is_finished(),
                "{decoy}: answered without the lookup"
            );
            assert!(
                started.elapsed() < auth_support::DEADLINE,
                "{decoy}: never waited"
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        tx.commit().await.unwrap();
        holder.close().await.unwrap();
        let answer = finish.await.unwrap();
        assert_eq!(
            (answer.status, answer.code()),
            (StatusCode::UNAUTHORIZED, "passkey_rejected".to_string()),
            "{decoy}"
        );
    }
    test.drop().await;
}

/// The email of the session of `cookie`.
async fn session_email(test: &AuthTest, cookie: &str) -> String {
    let session = test
        .call(Call::get("/api/auth/session/").cookie(cookie))
        .await
        .json();
    session["email"].as_str().unwrap().to_string()
}

/// With attestation "none" a logged-in client can register any credential id with a key of its
/// own. Mallory takes the credential id that Anna's email-first start names, and one that a
/// decoy start names, and registers both: each answer is the same 201, so a registration tells
/// a real id from a decoy by nothing. The copied id then logs in Mallory only (her handle, her
/// key); signed by her key it never logs in Anna, email first or discoverable, and Anna's own
/// passkey still does.
#[tokio::test]
async fn a_copied_credential_id_logs_in_only_the_account_that_registered_it() {
    use auth_support::passkeys::{claiming, with_claimed_id};
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let anna = test.login_by_link("anna@example.org").await;
    let mut annas_phone = authenticator();
    let annas = register(&test, &anna, &mut annas_phone, "Anna").await;
    let mallory = test.login_by_link("mallory@example.org").await;
    // The first id a start names: Anna's one passkey, or a decoy's first entry.
    let id_named_for = |start: &Value| -> Vec<u8> {
        let allow = start["options"]["allowCredentials"].as_array().unwrap();
        URL_SAFE_NO_PAD
            .decode(allow[0]["id"].as_str().unwrap())
            .unwrap()
    };
    let real_id = id_named_for(&login_start(&test, Some("anna@example.org")).await);
    let decoy_id = id_named_for(&login_start(&test, Some("niemand@example.org")).await);
    assert_eq!(
        real_id,
        URL_SAFE_NO_PAD
            .decode(annas["rawId"].as_str().unwrap())
            .unwrap()
    );

    // Both registrations answer alike.
    let mut mallorys_key = authenticator();
    let mut answers = Vec::new();
    let mut own_ids = Vec::new();
    for (claimed, name) in [(&real_id, "Kopie"), (&decoy_id, "Attrappe")] {
        let start = register_start(&test, &mallory).await.json();
        let created = create(&mut mallorys_key, &start["options"]);
        own_ids.push(created["rawId"].clone());
        let answer = register_finish(
            &test,
            &mallory,
            start["ceremony_id"].as_str().unwrap(),
            with_claimed_id(&created, claimed),
            name,
        )
        .await;
        let mut body = answer.json();
        for volatile in ["id", "created_at"] {
            body["passkey"][volatile] = Value::Null;
        }
        body["passkey"]["name"] = Value::Null;
        answers.push((answer.status, body));
    }
    assert_eq!(answers[0].0, StatusCode::CREATED, "{:?}", answers[0].1);
    assert_eq!(answers[0], answers[1]);
    let owners: Vec<String> = sqlx::query_scalar(
        "SELECT u.email FROM webauthn_credentials c JOIN users u ON u._id = c.user_id \
         WHERE c.credential_id = $1 ORDER BY u.email",
    )
    .bind(&real_id)
    .fetch_all(&test.db.pool)
    .await
    .unwrap();
    assert_eq!(owners, ["anna@example.org", "mallory@example.org"]);

    let rejected = |answer: &Answer| {
        assert_eq!(
            (answer.status, answer.code()),
            (StatusCode::UNAUTHORIZED, "passkey_rejected".to_string()),
            "{}",
            answer.text()
        )
    };
    // Signed by Mallory's key (which knows its credential by its own id), sent as the copy.
    let own = json!([{"type": "public-key", "id": own_ids[0]}]);
    let mut mallorys_signature = |options: &Value, handle: Option<&str>| {
        claiming(
            assert_with(&mut mallorys_key, options, Some(&own), handle),
            &real_id,
        )
    };
    let annas_handle = handle_of(&test, "anna@example.org").await;
    let mallorys_handle = handle_of(&test, "mallory@example.org").await;

    // Against Anna: email first (her start names the copied id), and discoverable with her
    // handle, with or without the copied id's other owner in the way.
    let start = login_start(&test, Some("anna@example.org")).await;
    rejected(&login_finish(&test, &start, mallorys_signature(&start["options"], None)).await);
    let start = login_start(&test, Some("anna@example.org")).await;
    rejected(
        &login_finish(
            &test,
            &start,
            mallorys_signature(&start["options"], Some(&annas_handle)),
        )
        .await,
    );
    let start = login_start(&test, None).await;
    rejected(
        &login_finish(
            &test,
            &start,
            mallorys_signature(&start["options"], Some(&annas_handle)),
        )
        .await,
    );
    assert_eq!(
        test.scalar::<i64>("SELECT count(*) FROM sessions WHERE method = 'Passkey'")
            .await,
        0
    );

    // Mallory's own discoverable login with the copied id: her account.
    let start = login_start(&test, None).await;
    let answer = login_finish(
        &test,
        &start,
        mallorys_signature(&start["options"], Some(&mallorys_handle)),
    )
    .await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text());
    assert_eq!(
        session_email(&test, &answer.session_cookie().unwrap()).await,
        "mallory@example.org"
    );
    // Anna's own passkey: Anna.
    let start = login_start(&test, Some("anna@example.org")).await;
    let answer = login_finish(
        &test,
        &start,
        assert_with(&mut annas_phone, &start["options"], None, None),
    )
    .await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text());
    assert_eq!(
        session_email(&test, &answer.session_cookie().unwrap()).await,
        "anna@example.org"
    );
    test.drop().await;
}

/// An email-first login of `email` with `key`; the session's cookie.
async fn passkey_login(test: &AuthTest, key: &mut SoftPasskey, email: &str) -> String {
    let start = login_start(test, Some(email)).await;
    let answer = login_finish(
        test,
        &start,
        assert_with(key, &start["options"], None, None),
    )
    .await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text());
    answer.session_cookie().unwrap()
}

/// Whether the cookie's session is live.
async fn live(test: &AuthTest, cookie: &str) -> bool {
    let answer = test
        .call(Call::get("/api/auth/session/").cookie(cookie))
        .await;
    match answer.status {
        StatusCode::OK => true,
        StatusCode::UNAUTHORIZED => false,
        other => panic!("{other}: {}", answer.text()),
    }
}

/// The ids of the sessions made by logins with the passkey `name`.
async fn sessions_of_passkey(test: &AuthTest, name: &str) -> Vec<i64> {
    sqlx::query_scalar(
        "SELECT s.id FROM sessions s JOIN webauthn_credentials c ON c._id = s.credential_id \
         WHERE c.name = $1 ORDER BY s.id",
    )
    .bind(name)
    .fetch_all(&test.db.pool)
    .await
    .unwrap()
}

/// Deleting a passkey ends exactly the sessions its logins made: a lost device's session goes
/// with its passkey. The open editors of those sessions are told at once, and when the
/// request's own session is one of them, its cookie is removed. The link session and the
/// other passkey's session stay.
#[tokio::test]
async fn deleting_a_passkey_ends_the_sessions_of_its_logins() {
    use backend::auth::Revocation;
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let link = test.login_by_link("anna@example.org").await;
    let mut phone = authenticator();
    let mut laptop = authenticator();
    register(&test, &link, &mut phone, "Handy").await;
    register(&test, &link, &mut laptop, "Laptop").await;
    let by_phone = passkey_login(&test, &mut phone, "anna@example.org").await;
    let by_phone_too = passkey_login(&test, &mut phone, "anna@example.org").await;
    let by_laptop = passkey_login(&test, &mut laptop, "anna@example.org").await;
    let phone_sessions = sessions_of_passkey(&test, "Handy").await;
    assert_eq!(phone_sessions.len(), 2);
    let ids = test
        .call(Call::get("/api/auth/passkeys/").cookie(&link))
        .await
        .json();
    let id_of = |name: &str| {
        ids["passkeys"]
            .as_array()
            .unwrap()
            .iter()
            .find(|passkey| passkey["name"] == name)
            .unwrap()["id"]
            .clone()
    };
    let (phone_id, laptop_id) = (id_of("Handy"), id_of("Laptop"));
    let mut revocations = test.state.auth.subscribe_revocations();

    // From a session of the phone itself: both of its sessions end, this one's cookie goes.
    let answer = test
        .call(
            Call::post("/api/auth/passkey_delete/", json!({"id": phone_id}))
                .cookie(&by_phone)
                .peer(&next_peer()),
        )
        .await;
    assert_eq!(answer.status, StatusCode::NO_CONTENT, "{}", answer.text());
    assert!(answer.clears_cookie());
    let mut told = Vec::new();
    while let Ok(revocation) = revocations.try_recv() {
        told.push(revocation);
    }
    assert_eq!(
        told,
        phone_sessions
            .iter()
            .map(|id| Revocation::Session(*id))
            .collect::<Vec<_>>()
    );
    assert!(!live(&test, &by_phone).await);
    assert!(!live(&test, &by_phone_too).await);
    assert!(live(&test, &by_laptop).await);
    assert!(live(&test, &link).await);

    // From the link session: the laptop's session ends, this one stays with its cookie.
    let laptop_sessions = sessions_of_passkey(&test, "Laptop").await;
    let answer = test
        .call(
            Call::post("/api/auth/passkey_delete/", json!({"id": laptop_id}))
                .cookie(&link)
                .peer(&next_peer()),
        )
        .await;
    assert_eq!(answer.status, StatusCode::NO_CONTENT, "{}", answer.text());
    assert!(
        answer.set_cookies().is_empty(),
        "{:?}",
        answer.set_cookies()
    );
    assert_eq!(
        revocations.try_recv().unwrap(),
        Revocation::Session(laptop_sessions[0])
    );
    assert!(revocations.try_recv().is_err());
    assert!(!live(&test, &by_laptop).await);
    assert!(live(&test, &link).await);
    // The ended sessions keep their row (for questions about a login) without the passkey.
    assert_eq!(
        test.scalar::<i64>(
            "SELECT count(*) FROM sessions WHERE method = 'Passkey' \
             AND credential_id IS NULL AND revoked_at IS NOT NULL"
        )
        .await,
        3
    );
    test.drop().await;
}

/// A deleted passkey logs in no more: not with an email-first ceremony started before the
/// delete (whose state still names it), not discoverable. Its address then gets what an
/// address without passkeys gets: the decoy entries, and a ceremony stored like a decoy's.
#[tokio::test]
async fn a_deleted_passkey_logs_in_no_more_and_its_address_gets_decoys() {
    use backend::auth::webauthn::decoy_credential_ids;
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let cookie = test.login_by_link("anna@example.org").await;
    let mut phone = authenticator();
    let credential = register(&test, &cookie, &mut phone, "Handy").await;
    let started_before = login_start(&test, Some("anna@example.org")).await;
    assert_eq!(
        started_before["options"]["allowCredentials"],
        allow_entry(&credential)
    );
    let signed_before = assert_with(&mut phone, &started_before["options"], None, None);
    let id = test
        .call(Call::get("/api/auth/passkeys/").cookie(&cookie))
        .await
        .json()["passkeys"][0]["id"]
        .clone();
    let answer = test
        .call(
            Call::post("/api/auth/passkey_delete/", json!({"id": id}))
                .cookie(&cookie)
                .peer(&next_peer()),
        )
        .await;
    assert_eq!(answer.status, StatusCode::NO_CONTENT, "{}", answer.text());
    let rejected = |answer: Answer| {
        assert_eq!(
            (answer.status, answer.code()),
            (StatusCode::UNAUTHORIZED, "passkey_rejected".to_string()),
            "{}",
            answer.text()
        )
    };
    rejected(login_finish(&test, &started_before, signed_before).await);
    let handle = handle_of(&test, "anna@example.org").await;
    let start = login_start(&test, None).await;
    rejected(
        login_finish(
            &test,
            &start,
            assert_with(
                &mut phone,
                &start["options"],
                Some(&allow_entry(&credential)),
                Some(&handle),
            ),
        )
        .await,
    );
    assert_eq!(
        test.scalar::<i64>("SELECT count(*) FROM sessions WHERE method = 'Passkey'")
            .await,
        0
    );

    // Now Anna's address is answered like one without an account.
    let auth = &test.state.auth;
    let decoys_of = |email: &str| -> Value {
        let ids = decoy_credential_ids(&auth.decoy_key(), email);
        Value::Array(
            ids.iter()
                .map(|id| json!({"type": "public-key", "id": URL_SAFE_NO_PAD.encode(id)}))
                .collect(),
        )
    };
    for email in ["anna@example.org", "niemand@example.org"] {
        let start = login_start(&test, Some(email)).await;
        assert_eq!(
            start["options"]["allowCredentials"],
            decoys_of(email),
            "{email}"
        );
        let stored_for: Option<String> = test
            .scalar(&format!(
                "SELECT user_id FROM webauthn_ceremonies WHERE _id = '{}'",
                start["ceremony_id"].as_str().unwrap()
            ))
            .await;
        assert_eq!(stored_for, None, "{email}");
    }
    test.drop().await;
}

/// A passkey is a whole login only with user verification. An answer whose authenticator
/// did not verify the user (no fingerprint, no PIN: the UV flag unset) is refused, for a
/// registration and for both kinds of login, and stores nothing.
#[tokio::test]
async fn an_answer_without_user_verification_is_refused() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let anna = test.login_by_link("anna@example.org").await;
    let without_verification = |options: &Value, selection: bool| {
        let mut options = options.clone();
        if selection {
            options["authenticatorSelection"]["userVerification"] = json!("discouraged");
        } else {
            options["userVerification"] = json!("discouraged");
        }
        options
    };
    let count = |table: &'static str| {
        let test = &test;
        async move {
            test.scalar::<i64>(&format!("SELECT count(*) FROM {table}"))
                .await
        }
    };

    // A registration.
    let start = register_start(&test, &anna).await.json();
    let mut no_pin = SoftPasskey::new(false);
    let credential = create(&mut no_pin, &without_verification(&start["options"], true));
    assert_eq!(flags(&credential) & 0x04, 0, "the user was not verified");
    let answer = register_finish(
        &test,
        &anna,
        start["ceremony_id"].as_str().unwrap(),
        credential,
        "Ohne PIN",
    )
    .await;
    assert_eq!(answer.status, StatusCode::UNAUTHORIZED, "{}", answer.text());
    assert_eq!(answer.code(), "passkey_rejected");
    assert_eq!(count("webauthn_credentials").await, 0);

    // A passkey that verifies, used without verifying.
    let mut key = authenticator();
    let registered = register(&test, &anna, &mut key, "Handy").await;
    let sessions = count("sessions").await;
    let handle = handle_of(&test, "anna@example.org").await;
    for email in [Some("anna@example.org"), None] {
        let start = login_start(&test, email).await;
        let allow = email.is_none().then(|| allow_entry(&registered));
        let assertion = assert_with(
            &mut key,
            &without_verification(&start["options"], false),
            allow.as_ref(),
            email.is_none().then_some(handle.as_str()),
        );
        assert_eq!(flags(&assertion) & 0x04, 0, "{email:?}");
        let answer = login_finish(&test, &start, assertion).await;
        assert_eq!(
            (answer.status, answer.code()),
            (StatusCode::UNAUTHORIZED, "passkey_rejected".to_string()),
            "{email:?}"
        );
        assert!(answer.session_cookie().is_none(), "{email:?}");
    }
    assert_eq!(count("sessions").await, sessions);
    // The same passkey with verification logs in.
    let start = login_start(&test, Some("anna@example.org")).await;
    let assertion = assert_with(&mut key, &start["options"], None, None);
    assert_ne!(flags(&assertion) & 0x04, 0);
    assert_eq!(
        login_finish(&test, &start, assertion).await.status,
        StatusCode::OK
    );
    test.drop().await;
}

/// The client data names the page the answer was made on. Only the website's own origin
/// counts: an answer made on a sibling host, on plain http of the website or on another
/// site is refused, for a registration and for both kinds of login, though everything else of
/// it (relying party, challenge, signature) is right.
#[tokio::test]
async fn an_answer_made_on_another_origin_is_refused() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let anna = test.login_by_link("anna@example.org").await;
    let mut key = authenticator();
    let registered = register(&test, &anna, &mut key, "Handy").await;
    let handle = handle_of(&test, "anna@example.org").await;
    let credentials: i64 = test
        .scalar("SELECT count(*) FROM webauthn_credentials")
        .await;
    let sessions: i64 = test.scalar("SELECT count(*) FROM sessions").await;
    for origin in [
        "https://mm.queer-augsburg.de",
        "http://queer-augsburg.de",
        "https://evil.example",
    ] {
        let start = register_start(&test, &anna).await.json();
        let credential = create_on(&mut authenticator(), &start["options"], origin);
        let answer = register_finish(
            &test,
            &anna,
            start["ceremony_id"].as_str().unwrap(),
            credential,
            "Fremd",
        )
        .await;
        assert_eq!(
            (answer.status, answer.code()),
            (StatusCode::UNAUTHORIZED, "passkey_rejected".to_string()),
            "registration on {origin}"
        );
        for email in [Some("anna@example.org"), None] {
            let start = login_start(&test, email).await;
            let allow = email.is_none().then(|| allow_entry(&registered));
            let assertion = assert_on(
                &mut key,
                &start["options"],
                allow.as_ref(),
                email.is_none().then_some(handle.as_str()),
                origin,
            );
            let answer = login_finish(&test, &start, assertion).await;
            assert_eq!(
                (answer.status, answer.code()),
                (StatusCode::UNAUTHORIZED, "passkey_rejected".to_string()),
                "login {email:?} on {origin}"
            );
        }
    }
    assert_eq!(
        test.scalar::<i64>("SELECT count(*) FROM webauthn_credentials")
            .await,
        credentials
    );
    assert_eq!(
        test.scalar::<i64>("SELECT count(*) FROM sessions").await,
        sessions
    );
    // On the website itself, the same way of answering works.
    let start = login_start(&test, None).await;
    let assertion = assert_on(
        &mut key,
        &start["options"],
        Some(&allow_entry(&registered)),
        Some(&handle),
        auth_support::UI_ORIGIN,
    );
    assert_eq!(
        login_finish(&test, &start, assertion).await.status,
        StatusCode::OK
    );
    test.drop().await;
}
