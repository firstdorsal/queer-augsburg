//! Passkeys end to end through the real router, with a software authenticator
//! (`webauthn-authenticator-rs` `SoftPasskey`) in the browser's place: register, list, rename
//! and delete, every way a registration must fail, and the sessions a deleted passkey ends.
//! A login that asks for a passkey's answer is in `auth_second_factor.rs`.

#![forbid(unsafe_code)]

use axum::http::StatusCode;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde_json::{json, Value};

mod auth_support;
mod db_support;
mod drop_guard;
use auth_support::passkeys::{
    authenticator, create, create_on, flags, next_peer, register, register_finish, register_start,
    with_claimed_id,
};
use auth_support::second_factor::{session_without_second_factor, Factor};
use auth_support::{AuthTest, Call, PASSKEY_ADDED, PASSKEY_REMOVED};
use webauthn_authenticator_rs::softpasskey::SoftPasskey;

#[tokio::test]
async fn register_and_list() {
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
    // No discoverable credential: Brave on Android never answers a request for one.
    assert_eq!(
        options["authenticatorSelection"]["residentKey"],
        "discouraged"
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
    assert!(mails[1]
        .text
        .contains("der Passkey „Handy“ als zweiter Schritt bei der Anmeldung hinzugefügt"));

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
    // A second ceremony, started while the account has no passkey to exclude from it.
    let second = register_start(&test, &here).await.json();
    // The first ceremony was left for its own session, which stores the passkey with it.
    let answer = register_finish(&test, &here, ceremony, credential.clone(), "Handy").await;
    assert_eq!(answer.status, StatusCode::CREATED, "{}", answer.text());
    // The same credential id stored for this user already: 409, and the ceremony is used up.
    // The id is claimed by another authenticator's registration, as a client of its own can
    // send it.
    let raw_id = URL_SAFE_NO_PAD
        .decode(credential["rawId"].as_str().unwrap())
        .unwrap();
    let anna: String = test
        .scalar("SELECT _id FROM users WHERE email = 'anna@example.org'")
        .await;
    let ceremony = second["ceremony_id"].as_str().unwrap();
    let claimed = with_claimed_id(&create(&mut authenticator(), &second["options"]), &raw_id);
    let answer = register_finish(&test, &here, ceremony, claimed.clone(), "Nochmal").await;
    assert_eq!(
        (answer.status, answer.code()),
        (StatusCode::CONFLICT, "passkey_exists".to_string())
    );
    let answer = register_finish(&test, &here, ceremony, claimed, "Nochmal").await;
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
    register(&test, &here, &mut phone, "Nummer 20").await;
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
    // The session that registered the passkey proved it by that, and went with it.
    assert!(answer.clears_cookie());
    // Mails: one added at once; the removal within ten minutes of it waits for the
    // housekeeping.
    test.mails_to("anna@example.org", PASSKEY_ADDED, 1);
    let removed = test
        .notices_when_due("anna@example.org", PASSKEY_REMOVED)
        .await;
    assert!(removed.text.contains("der Passkey „Laptop“ entfernt"));
    let anna = test.login_by_link("anna@example.org").await;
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

/// The four passkey routes draw from one allowance per client: a client that goes through
/// them in turn is refused after as many calls in total as the allowance has, on each of them.
#[tokio::test]
async fn the_passkey_routes_share_one_allowance_per_client() {
    let Some((test, _clock)) = AuthTest::with_stopped_limits().await else {
        return;
    };
    let anna = test.login_by_link("anna@example.org").await;
    let routes = [
        ("/api/auth/passkey_delete/", json!({"id": "unknown"})),
        (
            "/api/auth/passkey_rename/",
            json!({"id": "unknown", "name": "x"}),
        ),
        ("/api/auth/passkey_register_start/", json!({})),
        (
            "/api/auth/passkey_register_finish/",
            json!({"ceremony_id": "x", "name": "n", "credential": {}}),
        ),
    ];
    let peer = "198.51.100.60:1";
    let step = |(route, body): &(&str, Value)| {
        test.call(Call::post(route, body.clone()).cookie(&anna).peer(peer))
    };
    let allowed = auth_support::limits().passkey_steps_per_minute.get() as usize;
    for call in 0..allowed {
        let route = &routes[call % routes.len()];
        let answer = step(route).await;
        assert_ne!(
            answer.status,
            StatusCode::TOO_MANY_REQUESTS,
            "call {call}, {}",
            route.0
        );
    }
    for route in &routes {
        let answer = step(route).await;
        assert_eq!(answer.status, StatusCode::TOO_MANY_REQUESTS, "{}", route.0);
        assert_eq!(answer.code(), "rate_limited");
    }
    test.drop().await;
}

/// `@simplewebauthn/browser` 14 sends more than webauthn-rs's own struct: every field of its
/// `RegistrationResponseJSON` must be accepted.
#[tokio::test]
async fn the_registration_json_of_simplewebauthn_browser_is_accepted() {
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

/// A new passkey outlives every session, so adding one needs a login of the last 15 minutes, at the
/// start and for the ceremony at its end. What else a change of the second factors asks of a
/// login is in `auth_second_factor.rs`.
#[tokio::test]
async fn adding_a_passkey_needs_a_login_of_the_last_fifteen_minutes() {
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
    // …and a ceremony started in time, whose login is then set further back, at the end. The
    // account has a passkey by now, so its login proves it.
    let fresh = test
        .login_by_link_with("anna@example.org", Factor::Passkey(&mut phone))
        .await;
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
    assert_eq!(
        test.scalar::<i64>("SELECT count(*) FROM webauthn_credentials")
            .await,
        1
    );
    test.drop().await;
}

/// The ids of the sessions that name the passkey `name`.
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

/// Deleting a passkey ends exactly the sessions that name it: a lost device's session goes
/// with its passkey. Those are the sessions of a login that proved it as its second factor,
/// the session that registered it, and a row a release with a login by passkey alone wrote.
/// Their open editors are told at once, and when the request's own session is one of them,
/// its cookie is removed. The sessions that proved the account's other passkey stay.
#[tokio::test]
async fn deleting_a_passkey_ends_the_sessions_that_name_it() {
    use backend::auth::Revocation;
    const ANNA: &str = "anna@example.org";
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let setup = test.login_by_link(ANNA).await;
    let (mut phone, mut laptop) = (authenticator(), authenticator());
    register(&test, &setup, &mut phone, "Handy").await;
    register(&test, &setup, &mut laptop, "Laptop").await;
    let by_phone = test
        .login_by_link_with(ANNA, Factor::Passkey(&mut phone))
        .await;
    let by_laptop = test
        .login_by_link_with(ANNA, Factor::Passkey(&mut laptop))
        .await;
    let other_laptop = test
        .login_by_link_with(ANNA, Factor::Passkey(&mut laptop))
        .await;
    // The row of a login by the passkey alone: no login while the account has a passkey, and
    // a session of the phone's passkey all the same.
    let by_phone_alone = session_without_second_factor(&test, ANNA, "Passkey", Some("Handy")).await;
    assert!(test.session(&by_phone_alone).await.is_none());
    // The session that registered both proved the first by that.
    let phone_sessions = sessions_of_passkey(&test, "Handy").await;
    assert_eq!(phone_sessions.len(), 3);
    let ids = test
        .call(Call::get("/api/auth/passkeys/").cookie(&setup))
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
    let mut told = || {
        let mut ids = Vec::new();
        while let Ok(revocation) = revocations.try_recv() {
            match revocation {
                Revocation::Session(id) => ids.push(id),
                Revocation::User(user) => panic!("every session of {user}"),
            }
        }
        ids.sort_unstable();
        ids
    };

    // From a session of the laptop: the phone's sessions end, this one stays with its cookie.
    let answer = test
        .call(
            Call::post("/api/auth/passkey_delete/", json!({"id": phone_id}))
                .cookie(&by_laptop)
                .peer(&next_peer()),
        )
        .await;
    assert_eq!(answer.status, StatusCode::NO_CONTENT, "{}", answer.text());
    assert!(
        answer.set_cookies().is_empty(),
        "{:?}",
        answer.set_cookies()
    );
    assert_eq!(told(), phone_sessions);
    assert!(test.session(&setup).await.is_none());
    assert!(test.session(&by_phone).await.is_none());
    assert!(test.session(&by_phone_alone).await.is_none());
    assert!(test.session(&by_laptop).await.is_some());
    assert!(test.session(&other_laptop).await.is_some());

    // From a session of the laptop itself: both of its sessions end, this one's cookie goes.
    let laptop_sessions = sessions_of_passkey(&test, "Laptop").await;
    assert_eq!(laptop_sessions.len(), 2);
    let answer = test
        .call(
            Call::post("/api/auth/passkey_delete/", json!({"id": laptop_id}))
                .cookie(&by_laptop)
                .peer(&next_peer()),
        )
        .await;
    assert_eq!(answer.status, StatusCode::NO_CONTENT, "{}", answer.text());
    assert!(answer.clears_cookie());
    assert_eq!(told(), laptop_sessions);
    assert!(test.session(&by_laptop).await.is_none());
    assert!(test.session(&other_laptop).await.is_none());
    // The ended sessions keep their row (for questions about a login) without the passkey.
    assert_eq!(
        test.scalar::<i64>(
            "SELECT count(*) FROM sessions WHERE credential_id IS NULL \
             AND revoked_at IS NOT NULL"
        )
        .await,
        5
    );
    test.drop().await;
}

/// A passkey counts only with user verification. A registration whose authenticator did not
/// verify the user (no fingerprint, no PIN: the UV flag unset) is refused and stores nothing.
#[tokio::test]
async fn a_registration_without_user_verification_is_refused() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let anna = test.login_by_link("anna@example.org").await;
    let start = register_start(&test, &anna).await.json();
    let mut options = start["options"].clone();
    options["authenticatorSelection"]["userVerification"] = json!("discouraged");
    let mut no_pin = SoftPasskey::new(false);
    let credential = create(&mut no_pin, &options);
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
    assert_eq!(
        test.scalar::<i64>("SELECT count(*) FROM webauthn_credentials")
            .await,
        0
    );
    test.drop().await;
}

/// The client data names the page the answer was made on. Only the website's own origin
/// counts: a registration made on a sibling host, on plain http of the website or on another
/// site is refused, though everything else of it (relying party, challenge, signature) is
/// right.
#[tokio::test]
async fn a_registration_made_on_another_origin_is_refused() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let anna = test.login_by_link("anna@example.org").await;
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
    }
    assert_eq!(
        test.scalar::<i64>("SELECT count(*) FROM webauthn_credentials")
            .await,
        0
    );
    // On the website itself, the same way of answering works.
    let start = register_start(&test, &anna).await.json();
    let credential = create_on(
        &mut authenticator(),
        &start["options"],
        auth_support::UI_ORIGIN,
    );
    let answer = register_finish(
        &test,
        &anna,
        start["ceremony_id"].as_str().unwrap(),
        credential,
        "Eigen",
    )
    .await;
    assert_eq!(answer.status, StatusCode::CREATED, "{}", answer.text());
    test.drop().await;
}
