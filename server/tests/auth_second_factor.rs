//! A login with a second factor, end to end through the real router: the mailed link, then a
//! passkey of the account (a software authenticator in the browser's place) or a code of its
//! Authenticator-App. Every answer of `magic_link_verify` with what it leaves in the database,
//! the passkey step's start, and what a second factor means for the account's sessions.
//! The limits on wrong codes over time and the races are in `auth_second_factor_races.rs`.

#![forbid(unsafe_code)]

use axum::http::StatusCode;
use backend::auth::ids::CeremonyId;
use backend::auth::tokens::parse_token;
use backend::auth::{now_ms, Revocation};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde_json::{json, Value};
use webauthn_authenticator_rs::softpasskey::SoftPasskey;

mod auth_support;
mod db_support;
mod drop_guard;
use auth_support::passkeys::{
    authenticator, create, next_peer, register, register_finish, register_start, with_claimed_id,
};
use auth_support::second_factor::{
    account_with_passkey, authenticator_app, given_passkey, passkey_answer, passkey_answer_on,
    passkey_step, second_factor_start, session_without_second_factor, totp_code, unconfirmed_app,
    verify, verify_call, wrong_code, Factor, STEP_MS,
};
use auth_support::{Answer, AuthTest, Call};

const ANNA: &str = "anna@example.org";
const MALLORY: &str = "mallory@example.org";

const REQUIRED: (StatusCode, &str) = (StatusCode::UNAUTHORIZED, "second_factor_required");
const REJECTED: (StatusCode, &str) = (StatusCode::UNAUTHORIZED, "second_factor_rejected");
const CEREMONY_INVALID: (StatusCode, &str) = (StatusCode::BAD_REQUEST, "ceremony_invalid");
const INVALID_REQUEST: (StatusCode, &str) = (StatusCode::BAD_REQUEST, "invalid_request");
const LINK_VOID: (StatusCode, &str) = (StatusCode::GONE, "link_void");

/// The answer is the refusal `expected` and sets no cookie.
#[track_caller]
fn assert_refused(answer: &Answer, expected: (StatusCode, &str), what: &str) {
    assert_eq!(
        (answer.status, answer.code().as_str()),
        expected,
        "{what}: {}",
        answer.text()
    );
    assert!(answer.set_cookies().is_empty(), "{what}: sets a cookie");
}

async fn inspect(test: &AuthTest, token: &str) -> Answer {
    test.call(
        Call::post("/api/auth/magic_link_inspect/", json!({"token": token})).peer(&next_peer()),
    )
    .await
}

/// What the link's row says: the wrong second factors counted on it, when it was voided,
/// when it was used, and when it ends.
async fn link_row(test: &AuthTest, token: &str) -> (i32, Option<i64>, Option<i64>, i64) {
    sqlx::query_as(
        "SELECT second_factor_failures, voided_at, consumed_at, expires_at \
         FROM magic_link_tokens WHERE token_hash = $1",
    )
    .bind(&parse_token(token).unwrap()[..])
    .fetch_one(&test.db.pool)
    .await
    .unwrap()
}

/// The link is as it was mailed, but for `failures` wrong second factors.
#[track_caller]
fn assert_open(row: (i32, Option<i64>, Option<i64>, i64), failures: i32, what: &str) {
    assert_eq!((row.0, row.1, row.2), (failures, None, None), "{what}");
    assert!(row.3 > now_ms(), "{what}: expired");
}

/// Everything a login writes besides its link: the passkeys with their counters and last
/// use, the accounts' login and verification times, the sessions, the Authenticator-Apps.
async fn written(test: &AuthTest) -> String {
    test.scalar(
        "SELECT concat_ws(' | ', \
         (SELECT string_agg(passkey::text || coalesce(last_used_at::text, ' unused'), ', ' \
              ORDER BY _id) FROM webauthn_credentials), \
         (SELECT string_agg(_id || coalesce(last_login_at::text, '-') \
              || coalesce(email_verified_at::text, '-'), ', ' ORDER BY _id) FROM users), \
         (SELECT string_agg(id::text || coalesce(revoked_at::text, ' live'), ', ' ORDER BY id) \
              FROM sessions), \
         (SELECT string_agg(coalesce(last_used_step::text, '-') || ' ' || failures::text \
              || ' ' || coalesce(failures_since::text, '-'), ', ' ORDER BY id) \
              FROM totp_secrets))",
    )
    .await
}

/// What the session's row says of its login: method, second factor, whether that was proven
/// at the login's own time, and the name of the passkey it names.
async fn session_row(
    test: &AuthTest,
    cookie: &str,
) -> (String, Option<String>, bool, Option<String>) {
    sqlx::query_as(
        "SELECT s.method::text, s.second_factor::text, \
             s.second_factor_at IS NOT DISTINCT FROM s.created_at, c.name \
         FROM sessions s LEFT JOIN webauthn_credentials c ON c._id = s.credential_id \
         WHERE s.token_hash = $1",
    )
    .bind(&parse_token(cookie).unwrap()[..])
    .fetch_one(&test.db.pool)
    .await
    .unwrap()
}

async fn ceremonies(test: &AuthTest) -> i64 {
    test.scalar("SELECT count(*) FROM webauthn_ceremonies")
        .await
}

/// The signature counter the stored passkey `name` has, and when it was last used.
async fn passkey_use(test: &AuthTest, name: &str) -> (i64, Option<i64>) {
    sqlx::query_as(
        "SELECT (passkey #>> '{cred,counter}')::bigint, last_used_at FROM webauthn_credentials \
         WHERE name = $1",
    )
    .bind(name)
    .fetch_one(&test.db.pool)
    .await
    .unwrap()
}

/// An account without a second factor is logged in by its link alone, and what a request
/// gives as a second factor is not looked at: a code, or a passkey's answer to a ceremony of
/// somebody else. That holds for an address whose account the link makes, too.
#[tokio::test]
async fn an_account_without_a_second_factor_is_logged_in_by_the_link_alone_whatever_is_given() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    // The link makes the account; a code is given with it.
    let token = test.link_for("neu@example.org").await;
    assert_eq!(
        inspect(&test, &token).await.json(),
        json!({"email": "neu@example.org", "account_exists": false, "second_factors": []})
    );
    let answer = verify(&test, &token, Some(json!({"totp": "123456"}))).await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text());
    assert_eq!(
        answer.json(),
        json!({"redirect_to": "/ich", "created": true})
    );
    let cookie = answer.session_cookie().unwrap();
    assert_eq!(
        session_row(&test, &cookie).await,
        ("MagicLink".to_string(), None, false, None)
    );
    let body = test.session(&cookie).await.expect("a login");
    assert_eq!(body["second_factor"], Value::Null);
    assert_eq!(body["method"], "MagicLink");
    let (failures, voided, consumed, _) = link_row(&test, &token).await;
    assert_eq!((failures, voided), (0, None));
    assert!(consumed.is_some());

    // The account is there now, still without a second factor. Mallory's passkey answers a
    // ceremony of her own link, and the answer is given with the link of the other account.
    let (_, mut mallorys_key, _) = account_with_passkey(&test, MALLORY).await;
    let mallorys_link = test.link_for(MALLORY).await;
    let foreign = passkey_step(&test, &mallorys_link, &mut mallorys_key).await;
    let token = test.link_for("neu@example.org").await;
    assert_eq!(
        inspect(&test, &token).await.json(),
        json!({"email": "neu@example.org", "account_exists": true, "second_factors": []})
    );
    let answer = verify(&test, &token, Some(foreign)).await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text());
    assert_eq!(answer.json()["created"], false);
    let cookie = answer.session_cookie().unwrap();
    assert_eq!(
        session_row(&test, &cookie).await,
        ("MagicLink".to_string(), None, false, None)
    );
    // Mallory's ceremony was not touched: it is still the one of her link.
    assert_eq!(ceremonies(&test).await, 1);
    test.drop().await;
}

/// An account that has a second factor is not logged in by its link alone: the answer says
/// that one is needed, and the try leaves nothing behind. The link is as it was, the account
/// was not written, and the same link logs in once the second factor comes with it.
#[tokio::test]
async fn an_account_with_a_second_factor_is_not_logged_in_by_the_link_alone() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let (_, mut key, _) = account_with_passkey(&test, ANNA).await;
    let token = test.link_for(ANNA).await;
    assert_eq!(
        inspect(&test, &token).await.json(),
        json!({"email": ANNA, "account_exists": true, "second_factors": ["Passkey"]})
    );
    let before = written(&test).await;
    for body in [
        json!({"token": token}),
        json!({"token": token, "second_factor": null}),
    ] {
        let answer = test
            .call(Call::post("/api/auth/magic_link_verify/", body).peer(&next_peer()))
            .await;
        assert_refused(&answer, REQUIRED, "the link alone");
        assert_eq!(
            answer.json()["message"],
            "Für dein Konto ist ein zweiter Schritt bei der Anmeldung eingerichtet: ein Passkey \
             oder ein Code aus einer Authenticator-App. Bitte lade die Seite neu und öffne den \
             Link aus der E-Mail noch einmal."
        );
    }
    assert_open(link_row(&test, &token).await, 0, "after the link alone");
    assert_eq!(written(&test).await, before);

    let proof = passkey_step(&test, &token, &mut key).await;
    let answer = verify(&test, &token, Some(proof)).await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text());

    // Each kind of second factor is named, a passkey before the Authenticator-App.
    let secret = authenticator_app(&test.db, ANNA, now_ms()).await;
    let token = test.link_for(ANNA).await;
    assert_eq!(
        inspect(&test, &token).await.json()["second_factors"],
        json!(["Passkey", "Totp"])
    );
    assert_refused(&verify(&test, &token, None).await, REQUIRED, "both factors");
    test.execute("DELETE FROM webauthn_credentials").await;
    assert_eq!(
        inspect(&test, &token).await.json()["second_factors"],
        json!(["Totp"])
    );
    assert_refused(
        &verify(&test, &token, None).await,
        REQUIRED,
        "the app alone",
    );
    let code = totp_code(&secret, now_ms());
    let answer = verify(&test, &token, Some(json!({"totp": code}))).await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text());
    test.drop().await;
}

/// A second factor that is neither a code of six digits nor a passkey's answer is no second
/// factor at all: 400 `invalid_request`, before the link is looked at. Nothing is counted,
/// whether the account has a second factor or not, and the link logs in afterwards.
#[tokio::test]
async fn a_second_factor_of_no_known_shape_is_refused_and_counts_against_nothing() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let (_, mut key, _) = account_with_passkey(&test, ANNA).await;
    let secret = authenticator_app(&test.db, ANNA, now_ms()).await;
    let token = test.link_for(ANNA).await;
    let ceremony = second_factor_start(&test, &token).await.json();
    let ceremony_id = ceremony["ceremony_id"].as_str().unwrap().to_string();
    let credential = passkey_answer(&mut key, &ceremony["options"]);
    let without = |member: &str| {
        let mut credential = credential.clone();
        credential.as_object_mut().unwrap().remove(member);
        credential
    };
    let without_response = |member: &str| {
        let mut credential = credential.clone();
        let response = credential["response"].as_object_mut().unwrap();
        response.remove(member);
        credential
    };
    let before = written(&test).await;
    let malformed = [
        // Not six ASCII digits.
        json!({"totp": "12345"}),
        json!({"totp": "1234567"}),
        json!({"totp": "12345a"}),
        json!({"totp": "１２３４５６"}),
        json!({"totp": ""}),
        json!({"totp": "123 45"}),
        // Not a text.
        json!({"totp": 123456}),
        json!({"totp": null}),
        json!({"totp": ["123456"]}),
        // Both kinds, none, another kind, not an object.
        json!({"totp": "123456", "passkey": {"ceremony_id": ceremony_id, "credential": credential}}),
        json!({}),
        json!({"sms": "123456"}),
        json!("totp"),
        json!("123456"),
        json!(["totp", "123456"]),
        json!(123456),
        // A passkey's answer that is none.
        json!({"passkey": "x"}),
        json!({"passkey": {"ceremony_id": ceremony_id}}),
        json!({"passkey": {"credential": credential}}),
        json!({"passkey": {"ceremony_id": 5, "credential": credential}}),
        given_passkey(&ceremony_id, json!({})),
        given_passkey(&ceremony_id, json!("credential")),
        given_passkey(&ceremony_id, json!(null)),
        given_passkey(&ceremony_id, without("rawId")),
        given_passkey(&ceremony_id, without("response")),
        given_passkey(&ceremony_id, without_response("signature")),
        given_passkey(&ceremony_id, without_response("authenticatorData")),
        given_passkey(&ceremony_id, without_response("clientDataJSON")),
    ];
    for second_factor in &malformed {
        let answer = verify(&test, &token, Some(second_factor.clone())).await;
        assert_refused(&answer, INVALID_REQUEST, &second_factor.to_string());
    }
    assert_open(
        link_row(&test, &token).await,
        0,
        "after every malformed one",
    );
    assert_eq!(written(&test).await, before);
    assert_eq!(ceremonies(&test).await, 1, "the ceremony is still there");

    // The link, its ceremony and the code are as good as before.
    let proof = given_passkey(&ceremony_id, credential);
    let answer = verify(&test, &token, Some(proof)).await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text());
    let token = test.link_for(ANNA).await;
    let code = totp_code(&secret, now_ms());
    let spaced = format!(" {} {} ", &code[..3], &code[3..]);
    let answer = verify(&test, &token, Some(json!({"totp": spaced}))).await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text());

    // For an account without a second factor a malformed one is malformed all the same.
    let token = test.link_for("ohne@example.org").await;
    let answer = verify(&test, &token, Some(json!({"totp": "12345"}))).await;
    assert_refused(
        &answer,
        INVALID_REQUEST,
        "an account without a second factor",
    );
    assert_open(link_row(&test, &token).await, 0, "an account without one");
    test.drop().await;
}

/// A passkey's answer counts only with the ceremony that was started for the same link: with
/// an unknown ceremony, an expired one, the ceremony of another link of the same account or
/// the ceremony of a registration, the answer is 400 `ceremony_invalid`. Nothing is counted (a
/// ceremony lives shorter than a link), and a ceremony of another link stays there for its
/// own link.
#[tokio::test]
async fn a_passkey_answer_counts_only_with_the_ceremony_of_its_own_link() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let (cookie, mut key, _) = account_with_passkey(&test, ANNA).await;
    let own = test.link_for(ANNA).await;
    let other = test.link_for(ANNA).await;
    let start = second_factor_start(&test, &own).await.json();
    let ceremony_id = start["ceremony_id"].as_str().unwrap().to_string();
    let credential = passkey_answer(&mut key, &start["options"]);
    let registration = register_start(&test, &cookie).await.json();
    let before = written(&test).await;

    let unknown = CeremonyId::generate().to_string();
    for (link, ceremony, what) in [
        (&other, ceremony_id.as_str(), "the ceremony of another link"),
        (&own, unknown.as_str(), "an unknown ceremony"),
        (&own, "no-ceremony-id", "an id no ceremony has"),
        (
            &own,
            registration["ceremony_id"].as_str().unwrap(),
            "the ceremony of a registration",
        ),
    ] {
        let proof = given_passkey(ceremony, credential.clone());
        assert_refused(
            &verify(&test, link, Some(proof)).await,
            CEREMONY_INVALID,
            what,
        );
        assert_open(link_row(&test, link).await, 0, what);
    }
    assert_eq!(written(&test).await, before);
    assert_eq!(
        ceremonies(&test).await,
        2,
        "both ceremonies are still there"
    );

    // Expired, a moment ago: the link is still good, its ceremony is not.
    test.execute(&format!(
        "UPDATE webauthn_ceremonies SET expires_at = {} WHERE magic_link_token_id IS NOT NULL",
        now_ms()
    ))
    .await;
    let proof = given_passkey(&ceremony_id, credential.clone());
    let answer = verify(&test, &own, Some(proof.clone())).await;
    assert_refused(&answer, CEREMONY_INVALID, "an expired ceremony");
    assert_open(link_row(&test, &own).await, 0, "an expired ceremony");
    assert_eq!(written(&test).await, before);

    // The ceremony was left in place for its own link every time: there it counts.
    test.execute(&format!(
        "UPDATE webauthn_ceremonies SET expires_at = {} WHERE magic_link_token_id IS NOT NULL",
        now_ms() + 60_000
    ))
    .await;
    let answer = verify(&test, &own, Some(proof.clone())).await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text());
    // A ceremony is used once.
    let again = verify(&test, &other, Some(proof)).await;
    assert_refused(&again, CEREMONY_INVALID, "a used ceremony");
    test.drop().await;
}

/// The answer is verified against the passkeys the ceremony holds, which are those of the
/// account it was started for. So a ceremony counts only for the account of its link: one
/// that was started for another account is no ceremony of this login, also when it names
/// this link. Mallory has a passkey of her own key under the credential id of Anna's (a
/// client that registers with attestation "none" picks its id), and her ceremony, in which
/// her key answers under that id, is put on Anna's link.
#[tokio::test]
async fn a_ceremony_started_for_another_account_is_no_ceremony_of_the_login() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let (_, _, annas) = account_with_passkey(&test, ANNA).await;
    let annas_id = annas["rawId"].as_str().unwrap().to_string();
    let (mut mallorys_key, real_id) = register_copy(&test, MALLORY, &annas_id).await;

    let mallorys_link = test.link_for(MALLORY).await;
    let start = second_factor_start(&test, &mallorys_link).await.json();
    let copy = passkey_answer_as(&mut mallorys_key, &start["options"], &real_id, &annas_id);
    let proof = given_passkey(start["ceremony_id"].as_str().unwrap(), copy);
    let annas_link = test.link_for(ANNA).await;
    // What no route does: Mallory's ceremony on Anna's link.
    let moved = sqlx::query(
        "UPDATE webauthn_ceremonies SET magic_link_token_id = \
         (SELECT id FROM magic_link_tokens WHERE token_hash = $1)",
    )
    .bind(&parse_token(&annas_link).unwrap()[..])
    .execute(&test.db.pool)
    .await
    .unwrap()
    .rows_affected();
    assert_eq!(moved, 1);
    let before = written(&test).await;
    let answer = verify(&test, &annas_link, Some(proof)).await;
    assert_refused(&answer, CEREMONY_INVALID, "another account's ceremony");
    assert_open(
        link_row(&test, &annas_link).await,
        0,
        "another account's ceremony",
    );
    assert_eq!(written(&test).await, before);
    // The refusal took nothing, the ceremony neither: it is where it was.
    assert_eq!(ceremonies(&test).await, 1);
    test.drop().await;
}

/// The account of `email` with a passkey of a key of its own stored under the credential id
/// `claimed_id` (base64url), which another account's passkey has: the key, and the id the key
/// itself knows its credential by.
async fn register_copy(test: &AuthTest, email: &str, claimed_id: &str) -> (SoftPasskey, String) {
    let cookie = test.login_by_link(email).await;
    let mut key = authenticator();
    let start = register_start(test, &cookie).await.json();
    let created = create(&mut key, &start["options"]);
    let real_id = created["rawId"].as_str().unwrap().to_string();
    let claimed = with_claimed_id(&created, &URL_SAFE_NO_PAD.decode(claimed_id).unwrap());
    let ceremony = start["ceremony_id"].as_str().unwrap();
    let finish = register_finish(test, &cookie, ceremony, claimed, "Kopie").await;
    assert_eq!(finish.status, StatusCode::CREATED, "{}", finish.text());
    (key, real_id)
}

/// The answer of `key` to `options`, sent under the credential id `claimed_id`: the key signs
/// for the credential it knows as `real_id`, and the id of an answer is not signed.
fn passkey_answer_as(
    key: &mut SoftPasskey,
    options: &Value,
    real_id: &str,
    claimed_id: &str,
) -> Value {
    let mut options = options.clone();
    options["allowCredentials"] = json!([{"type": "public-key", "id": real_id}]);
    let mut signed = passkey_answer(key, &options);
    signed["id"] = json!(claimed_id);
    signed["rawId"] = json!(claimed_id);
    signed
}

/// The ceremony of a fresh link of `email`: the link, the ceremony's id and its options.
async fn fresh_ceremony(test: &AuthTest, email: &str) -> (String, String, Value) {
    let token = test.link_for(email).await;
    let start = second_factor_start(test, &token).await;
    assert_eq!(start.status, StatusCode::OK, "{}", start.text());
    let start = start.json();
    let ceremony_id = start["ceremony_id"].as_str().unwrap().to_string();
    (token, ceremony_id, start["options"].clone())
}

/// A passkey's answer that does not verify is 401 `second_factor_rejected`, whatever is wrong
/// with it: a garbled signature, an answer to an earlier ceremony, one made on another origin,
/// one without user verification, one that names another account's user handle, a counter
/// that did not grow past the stored one. Each is counted on its link and uses its ceremony
/// up, and that is all it leaves: the passkey, the account and the sessions are as before.
#[tokio::test]
async fn a_passkey_answer_that_does_not_verify_is_counted_on_its_link_and_writes_nothing_else() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let (_, mut key, _) = account_with_passkey(&test, ANNA).await;
    let handle: uuid::Uuid = test.scalar("SELECT webauthn_user_id FROM users").await;
    let before = written(&test).await;
    assert_eq!(passkey_use(&test, "Handy").await, (0, None));

    #[derive(Debug)]
    enum Wrong {
        GarbledSignature,
        EarlierCeremony,
        SiblingOrigin,
        PlainHttp,
        AnotherSite,
        NoUserVerification,
        AnotherUsersHandle,
    }
    for wrong in [
        Wrong::GarbledSignature,
        Wrong::EarlierCeremony,
        Wrong::SiblingOrigin,
        Wrong::PlainHttp,
        Wrong::AnotherSite,
        Wrong::NoUserVerification,
        Wrong::AnotherUsersHandle,
    ] {
        let what = format!("{wrong:?}");
        let (token, mut ceremony_id, options) = fresh_ceremony(&test, ANNA).await;
        let credential = match wrong {
            Wrong::GarbledSignature => {
                let mut credential = passkey_answer(&mut key, &options);
                credential["response"]["signature"] = json!("AAAA");
                credential
            }
            Wrong::EarlierCeremony => {
                // The link's next ceremony takes the place of the one this answers.
                let earlier = passkey_answer(&mut key, &options);
                let next = second_factor_start(&test, &token).await.json();
                ceremony_id = next["ceremony_id"].as_str().unwrap().to_string();
                earlier
            }
            Wrong::SiblingOrigin => {
                passkey_answer_on(&mut key, &options, "https://mm.queer-augsburg.de")
            }
            Wrong::PlainHttp => passkey_answer_on(&mut key, &options, "http://queer-augsburg.de"),
            Wrong::AnotherSite => passkey_answer_on(&mut key, &options, "https://evil.example"),
            Wrong::NoUserVerification => {
                let mut options = options.clone();
                options["userVerification"] = json!("discouraged");
                let credential = passkey_answer(&mut key, &options);
                assert_eq!(flags(&credential) & 0x04, 0, "the user was not verified");
                credential
            }
            Wrong::AnotherUsersHandle => {
                let mut credential = passkey_answer(&mut key, &options);
                credential["response"]["userHandle"] =
                    json!(URL_SAFE_NO_PAD.encode(uuid::Uuid::new_v4().as_bytes()));
                credential
            }
        };
        let proof = given_passkey(&ceremony_id, credential);
        let refused = verify(&test, &token, Some(proof.clone())).await;
        assert_refused(&refused, REJECTED, &what);
        assert_open(link_row(&test, &token).await, 1, &what);
        assert_eq!(written(&test).await, before, "{what}");
        assert_eq!(
            ceremonies(&test).await,
            0,
            "{what}: the ceremony is used up"
        );
        // The same answer again finds no ceremony, and that is not counted.
        let again = verify(&test, &token, Some(proof)).await;
        assert_refused(&again, CEREMONY_INVALID, &what);
        assert_open(link_row(&test, &token).await, 1, &what);
    }

    // The way of answering is a working one: on the website, with user verification and the
    // account's own handle, the passkey logs in, and its counter and the time of its use are
    // stored.
    let (token, ceremony_id, options) = fresh_ceremony(&test, ANNA).await;
    let mut credential = passkey_answer_on(&mut key, &options, auth_support::UI_ORIGIN);
    assert_ne!(flags(&credential) & 0x04, 0, "the user was verified");
    credential["response"]["userHandle"] = json!(URL_SAFE_NO_PAD.encode(handle.as_bytes()));
    let proof = given_passkey(&ceremony_id, credential);
    let logged_in = verify(&test, &token, Some(proof)).await;
    assert_eq!(logged_in.status, StatusCode::OK, "{}", logged_in.text());
    let (counter, last_used_at) = passkey_use(&test, "Handy").await;
    assert!(counter > 0, "{counter}");
    assert!(last_used_at.is_some());
    test.drop().await;
}

/// The flags byte of an assertion's authenticator data: user present 0x01, user verified
/// 0x04.
fn flags(credential: &Value) -> u8 {
    let data = credential["response"]["authenticatorData"]
        .as_str()
        .unwrap();
    URL_SAFE_NO_PAD.decode(data).unwrap()[32]
}

/// The signature counter is judged against the stored passkey as it is when the answer is
/// checked, not as it was when the ceremony started: an answer whose ceremony began before
/// the stored counter was raised is refused, and the row stays as it was raised. With the
/// counter back where the ceremony saw it, the next answer is taken and moves it on.
#[tokio::test]
async fn a_counter_raised_during_the_ceremony_is_judged_at_its_end() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let (_, mut key, _) = account_with_passkey(&test, ANNA).await;
    let set_counter = |value: u32| {
        let sql = format!(
            "UPDATE webauthn_credentials \
             SET passkey = jsonb_set(passkey, '{{cred,counter}}', '{value}')"
        );
        let test = &test;
        async move { test.execute(&sql).await }
    };
    let (token, ceremony_id, options) = fresh_ceremony(&test, ANNA).await;
    let credential = passkey_answer(&mut key, &options);
    set_counter(1000).await;
    let before = written(&test).await;
    let proof = given_passkey(&ceremony_id, credential);
    assert_refused(
        &verify(&test, &token, Some(proof)).await,
        REJECTED,
        "a counter behind",
    );
    assert_eq!(written(&test).await, before);
    assert_eq!(passkey_use(&test, "Handy").await, (1000, None));

    // The authenticator has counted once; from 0 its next answer is ahead again.
    set_counter(0).await;
    let proof = passkey_step(&test, &token, &mut key).await;
    let answer = verify(&test, &token, Some(proof)).await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text());
    assert_eq!(passkey_use(&test, "Handy").await.0, 2);
    test.drop().await;
}

/// A credential id is unique per account only, and a passkey answers only for the account it
/// is stored for. Mallory's own passkey does not answer for Anna. Neither does Mallory's copy:
/// a passkey of her key that she registered under the credential id of Anna's. In Mallory's
/// own login that copy is her passkey and logs her in, so the way of answering is a working
/// one. And a passkey that was deleted answers for nobody, also in a ceremony that was
/// started while it was there.
#[tokio::test]
async fn a_passkey_answers_only_for_the_account_it_is_stored_for() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let (annas_session, mut annas_key, annas) = account_with_passkey(&test, ANNA).await;
    let annas_id = annas["rawId"].as_str().unwrap().to_string();
    let (mut copy_key, copy_real_id) = register_copy(&test, MALLORY, &annas_id).await;
    let before = written(&test).await;

    // Mallory's key under Anna's credential id, in Anna's ceremony.
    let (token, ceremony_id, options) = fresh_ceremony(&test, ANNA).await;
    let copy = passkey_answer_as(&mut copy_key, &options, &copy_real_id, &annas_id);
    let proof = given_passkey(&ceremony_id, copy);
    assert_refused(
        &verify(&test, &token, Some(proof)).await,
        REJECTED,
        "the copy",
    );
    assert_open(link_row(&test, &token).await, 1, "the copy");
    // The same with Anna's user handle.
    let handle: uuid::Uuid = test
        .scalar(&format!(
            "SELECT webauthn_user_id FROM users WHERE email = '{ANNA}'"
        ))
        .await;
    let start = second_factor_start(&test, &token).await.json();
    let mut copy = passkey_answer_as(&mut copy_key, &start["options"], &copy_real_id, &annas_id);
    copy["response"]["userHandle"] = json!(URL_SAFE_NO_PAD.encode(handle.as_bytes()));
    let proof = given_passkey(start["ceremony_id"].as_str().unwrap(), copy);
    assert_refused(
        &verify(&test, &token, Some(proof)).await,
        REJECTED,
        "with her handle",
    );
    // Under the id the key itself has, it is a credential Anna does not have.
    let start = second_factor_start(&test, &token).await.json();
    let own_id = passkey_answer_as(
        &mut copy_key,
        &start["options"],
        &copy_real_id,
        &copy_real_id,
    );
    let proof = given_passkey(start["ceremony_id"].as_str().unwrap(), own_id);
    assert_refused(
        &verify(&test, &token, Some(proof)).await,
        REJECTED,
        "another credential",
    );
    assert_open(link_row(&test, &token).await, 3, "three refusals");
    assert_eq!(written(&test).await, before);

    // In Mallory's login the copy is the stored passkey, and Anna's own passkey is not.
    let (token, ceremony_id, options) = fresh_ceremony(&test, MALLORY).await;
    let annas_answer = passkey_answer(&mut annas_key, &options);
    let proof = given_passkey(&ceremony_id, annas_answer);
    assert_refused(
        &verify(&test, &token, Some(proof)).await,
        REJECTED,
        "Anna's for Mallory",
    );
    let start = second_factor_start(&test, &token).await.json();
    let copy = passkey_answer_as(&mut copy_key, &start["options"], &copy_real_id, &annas_id);
    let proof = given_passkey(start["ceremony_id"].as_str().unwrap(), copy);
    let answer = verify(&test, &token, Some(proof)).await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text());
    let mallorys_session = answer.session_cookie().unwrap();
    assert_eq!(
        test.session(&mallorys_session).await.unwrap()["email"],
        MALLORY
    );
    assert_eq!(
        session_row(&test, &mallorys_session).await.3.as_deref(),
        Some("Kopie")
    );
    assert_eq!(
        passkey_use(&test, "Handy").await,
        (0, None),
        "Anna's is untouched"
    );

    // A passkey deleted after its ceremony began: Anna has a second one, so her login still
    // asks for a passkey, and the deleted one does not answer.
    let mut second_key = authenticator();
    register(&test, &annas_session, &mut second_key, "Laptop").await;
    let (token, ceremony_id, options) = fresh_ceremony(&test, ANNA).await;
    let credential = passkey_answer(&mut annas_key, &options);
    test.execute("DELETE FROM webauthn_credentials WHERE name = 'Handy'")
        .await;
    let proof = given_passkey(&ceremony_id, credential);
    assert_refused(
        &verify(&test, &token, Some(proof)).await,
        REJECTED,
        "a deleted passkey",
    );
    assert_open(link_row(&test, &token).await, 1, "a deleted passkey");
    let proof = passkey_step(&test, &token, &mut second_key).await;
    let answer = verify(&test, &token, Some(proof)).await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text());
    test.drop().await;
}

/// `@simplewebauthn/browser` 14 sends more than webauthn-rs's own struct: every field of its
/// `AuthenticationResponseJSON` is accepted by the route's own decoding.
#[tokio::test]
async fn the_authentication_json_of_simplewebauthn_browser_is_accepted() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let (_, mut key, _) = account_with_passkey(&test, ANNA).await;
    let handle: uuid::Uuid = test.scalar("SELECT webauthn_user_id FROM users").await;
    let (token, ceremony_id, options) = fresh_ceremony(&test, ANNA).await;
    let made = passkey_answer(&mut key, &options);
    let authentication = json!({
        "id": made["id"],
        "rawId": made["rawId"],
        "response": {
            "clientDataJSON": made["response"]["clientDataJSON"],
            "authenticatorData": made["response"]["authenticatorData"],
            "signature": made["response"]["signature"],
            "userHandle": URL_SAFE_NO_PAD.encode(handle.as_bytes())
        },
        "authenticatorAttachment": "cross-platform",
        "clientExtensionResults": {},
        "type": "public-key"
    });
    let proof = given_passkey(&ceremony_id, authentication);
    let answer = verify(&test, &token, Some(proof)).await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text());
    test.drop().await;
}

/// A login with a second factor: the session's row says which was proven, at the login's
/// time, and names the passkey; the session's answer names the kind. The link is used up, the
/// account's login time is set, the passkey's counter and the code's step are stored, and
/// the ceremony is gone.
#[tokio::test]
async fn a_login_records_the_second_factor_it_proved() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let (_, mut key, _) = account_with_passkey(&test, ANNA).await;
    let secret = authenticator_app(&test.db, ANNA, now_ms()).await;
    test.execute("UPDATE users SET last_login_at = 1").await;

    let token = test.link_for(ANNA).await;
    let proof = passkey_step(&test, &token, &mut key).await;
    let started = now_ms();
    let answer = verify(&test, &token, Some(proof)).await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text());
    assert_eq!(
        answer.json(),
        json!({"redirect_to": "/ich", "created": false})
    );
    let cookie = answer.session_cookie().unwrap();
    assert_eq!(
        session_row(&test, &cookie).await,
        (
            "MagicLink".to_string(),
            Some("Passkey".to_string()),
            true,
            Some("Handy".to_string())
        )
    );
    let body = test.session(&cookie).await.expect("a login");
    assert_eq!(body["second_factor"], "Passkey");
    assert_eq!(body["method"], "MagicLink");
    let (failures, voided, consumed, _) = link_row(&test, &token).await;
    assert_eq!((failures, voided), (0, None));
    assert!(consumed.is_some_and(|at| at >= started));
    let (counter, last_used_at) = passkey_use(&test, "Handy").await;
    assert_eq!(counter, 1);
    assert_eq!(last_used_at, consumed);
    assert_eq!(
        test.scalar::<Option<i64>>("SELECT last_login_at FROM users")
            .await,
        consumed
    );
    assert_eq!(ceremonies(&test).await, 0);

    // With a code, after four wrong ones: the link takes one more try, and the right code
    // logs in with it. It leaves the count of wrong codes as it is.
    let token = test.link_for(ANNA).await;
    for failure in 1..=4 {
        let wrong = wrong_code(&secret, now_ms());
        let refused = verify(&test, &token, Some(json!({"totp": wrong}))).await;
        assert_refused(&refused, REJECTED, "a wrong code");
        assert_open(link_row(&test, &token).await, failure, "a wrong code");
    }
    let at = now_ms();
    let code = totp_code(&secret, at);
    let answer = verify(&test, &token, Some(json!({"totp": code}))).await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text());
    let cookie = answer.session_cookie().unwrap();
    assert_eq!(
        session_row(&test, &cookie).await,
        (
            "MagicLink".to_string(),
            Some("Totp".to_string()),
            true,
            None
        )
    );
    assert_eq!(
        test.session(&cookie).await.unwrap()["second_factor"],
        "Totp"
    );
    let app: (Option<i64>, i32, bool) = sqlx::query_as(
        "SELECT last_used_step, failures, failures_since IS NOT NULL FROM totp_secrets",
    )
    .fetch_one(&test.db.pool)
    .await
    .unwrap();
    assert_eq!(app, (Some(at / STEP_MS), 4, true));
    // The link took four wrong codes before it logged in.
    let (failures, voided, consumed, _) = link_row(&test, &token).await;
    assert_eq!((failures, voided), (4, None));
    assert!(consumed.is_some());
    test.drop().await;
}

/// A code that is not the app's, a code that was used before, and a code for an account
/// whose Authenticator-App was never confirmed get one answer, byte for byte, that tells
/// nothing of the three apart and holds neither the code nor anything of the secret. Each
/// is counted on its link, and on the account's app if it has a confirmed one.
#[tokio::test]
async fn a_wrong_code_a_used_code_and_a_code_without_an_app_get_one_answer() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let (_, _key, _) = account_with_passkey(&test, ANNA).await;
    let secret = authenticator_app(&test.db, ANNA, now_ms()).await;
    let app = || async {
        sqlx::query_as::<_, (Option<i64>, i32)>(
            "SELECT t.last_used_step, t.failures FROM totp_secrets t \
             JOIN users u ON u._id = t.user_id WHERE u.email = $1",
        )
        .bind(ANNA)
        .fetch_one(&test.db.pool)
        .await
        .unwrap()
    };

    // Wrong.
    let token = test.link_for(ANNA).await;
    let wrong = wrong_code(&secret, now_ms());
    let wrong_answer = verify(&test, &token, Some(json!({"totp": wrong}))).await;
    assert_refused(&wrong_answer, REJECTED, "a wrong code");
    assert_open(link_row(&test, &token).await, 1, "a wrong code");
    let (step_before, failures) = app().await;
    assert_eq!(failures, 1);

    // Right, once: the same link, which a refusal does not use up.
    let code = totp_code(&secret, now_ms());
    let answer = verify(&test, &token, Some(json!({"totp": code}))).await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text());
    let (step, failures) = app().await;
    assert!(step > step_before);
    assert_eq!(failures, 1);

    // Used: the same code with the next link.
    let token = test.link_for(ANNA).await;
    let used_answer = verify(&test, &token, Some(json!({"totp": code}))).await;
    assert_refused(&used_answer, REJECTED, "a used code");
    assert_open(link_row(&test, &token).await, 1, "a used code");
    assert_eq!(app().await, (step, 2));

    // No confirmed app: Mallory has a passkey, and a secret no code ever confirmed. Its own
    // right code is no second factor.
    account_with_passkey(&test, MALLORY).await;
    let unconfirmed = unconfirmed_app(&test.db, MALLORY, now_ms()).await;
    let token = test.link_for(MALLORY).await;
    assert_eq!(
        inspect(&test, &token).await.json()["second_factors"],
        json!(["Passkey"]),
        "an unconfirmed app is no second factor"
    );
    let unconfirmed_code = totp_code(&unconfirmed, now_ms());
    let none_answer = verify(&test, &token, Some(json!({"totp": unconfirmed_code}))).await;
    assert_refused(&none_answer, REJECTED, "a code without a confirmed app");
    assert_open(
        link_row(&test, &token).await,
        1,
        "a code without a confirmed app",
    );
    let untouched: (Option<i64>, i32, Option<i64>) = sqlx::query_as(
        "SELECT last_used_step, failures, failures_since FROM totp_secrets \
         WHERE confirmed_at IS NULL",
    )
    .fetch_one(&test.db.pool)
    .await
    .unwrap();
    assert_eq!(untouched, (None, 0, None));

    assert_eq!(wrong_answer.body, used_answer.body);
    assert_eq!(wrong_answer.body, none_answer.body);
    let text = wrong_answer.text();
    assert_eq!(
        wrong_answer.json()["message"],
        "Der Passkey oder der Code wurde nicht angenommen. Bitte versuche es noch einmal. Nach \
         5 falschen Versuchen brauchst du einen neuen Anmeldelink."
    );
    for secret_part in [wrong.as_str(), code.as_str(), unconfirmed_code.as_str()] {
        assert!(!text.contains(secret_part), "{text}");
    }
    test.drop().await;
}

const VOID_MESSAGE: &str = "Dieser Anmeldelink gilt nicht mehr, weil der zweite Schritt der \
                            Anmeldung damit 5-mal nicht geklappt hat. Bitte fordere einen neuen \
                            an.";
const BLOCK_MESSAGE: &str =
    "Für dein Konto wurden zu viele falsche Codes eingegeben. Deshalb wird \
                             bis zu 24 Stunden lang kein Code aus deiner Authenticator-App \
                             angenommen. Prüfe, ob die Uhr deines Telefons richtig geht. Hast du \
                             auch einen Passkey eingerichtet, verwende ihn; sonst wende dich an \
                             den Vorstand.";

/// The fifth wrong second factor given with a link voids it, whichever kinds they were, a
/// code or a passkey's answer. The four before it are answered alike; the fifth is answered
/// as every later use of the link is, 410 `link_void`: the page must offer a new link, not
/// another try. From then on the link is dead for everything: looking at it, starting its
/// passkey step and using it, also with the right code, which is not taken. The row says when
/// it was voided and ends at that moment, which is what a server from before the second
/// factor reads.
#[tokio::test]
async fn the_fifth_wrong_second_factor_voids_the_link() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let (_, mut key, _) = account_with_passkey(&test, ANNA).await;
    let secret = authenticator_app(&test.db, ANNA, now_ms()).await;
    let mut token = String::new();
    // The fifth is a code, and then, with the next link, a passkey's answer that does not
    // verify; the other kind in between.
    for passkey_at in [0, 1] {
        token = test.link_for(ANNA).await;
        let started = now_ms();
        let mut answers = Vec::new();
        for failure in 1..=5 {
            assert_open(link_row(&test, &token).await, failure - 1, "before");
            let second_factor = if failure % 2 == passkey_at {
                let mut given = passkey_step(&test, &token, &mut key).await;
                given["passkey"]["credential"]["response"]["signature"] = json!("AAAA");
                given
            } else {
                json!({"totp": wrong_code(&secret, now_ms())})
            };
            let answer = verify(&test, &token, Some(second_factor)).await;
            if failure < 5 {
                assert_refused(&answer, REJECTED, &format!("failure {failure}"));
                answers.push(answer.body);
            } else {
                assert_refused(&answer, LINK_VOID, "the fifth failure");
                assert_eq!(answer.json()["message"], VOID_MESSAGE);
            }
        }
        assert!(answers.iter().all(|body| *body == answers[0]));
        let (failures, voided_at, consumed_at, expires_at) = link_row(&test, &token).await;
        assert_eq!((failures, consumed_at), (5, None));
        let voided_at = voided_at.expect("voided");
        assert!(voided_at >= started && voided_at <= now_ms());
        assert_eq!(expires_at, voided_at);
        // The ceremony of the link went with the passkey's answer that used it.
        assert_eq!(ceremonies(&test).await, 0);
    }
    // Five of the ten were codes: the account's app counted them.
    assert_eq!(
        test.scalar::<i32>("SELECT failures FROM totp_secrets")
            .await,
        5
    );

    let before = written(&test).await;
    let looked_at = inspect(&test, &token).await;
    assert_refused(&looked_at, LINK_VOID, "inspect");
    assert_eq!(looked_at.json()["message"], VOID_MESSAGE);
    assert_refused(
        &second_factor_start(&test, &token).await,
        LINK_VOID,
        "start",
    );
    assert_refused(
        &verify(&test, &token, None).await,
        LINK_VOID,
        "the link alone",
    );
    let code = totp_code(&secret, now_ms());
    let right = verify(&test, &token, Some(json!({"totp": code}))).await;
    assert_refused(&right, LINK_VOID, "the right code");
    assert_eq!(written(&test).await, before);
    assert_eq!(
        link_row(&test, &token).await.0,
        5,
        "a dead link counts no more"
    );
    assert_eq!(ceremonies(&test).await, 0);

    // The code was not taken: with a new link it logs in.
    let token = test.link_for(ANNA).await;
    let answer = verify(&test, &token, Some(json!({"totp": code}))).await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text());
    test.drop().await;
}

/// The wrong code that is the last one of its link, or the last one before the account's
/// codes are blocked, is told what it did: 410 `link_void` for the link, the text of the block
/// for the codes, and both for a code that did both. In each of these places a code that is
/// not the app's and a code that was used before get one answer, byte for byte, and so does a
/// code for an account without a confirmed Authenticator-App where it can stand (its link;
/// nothing counts codes on such an account).
#[tokio::test]
async fn a_wrong_code_that_voids_the_link_or_blocks_the_codes_is_told_so() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    test.login_by_link(ANNA).await;
    let now = now_ms();
    let secret = authenticator_app(&test.db, ANNA, now).await;
    // A used code: the one of the step the app last took a code of.
    let used = totp_code(&secret, now);
    test.execute(&format!(
        "UPDATE totp_secrets SET last_used_step = {}",
        now / STEP_MS
    ))
    .await;
    // Mallory has a passkey, and a secret no code ever confirmed.
    account_with_passkey(&test, MALLORY).await;
    let unconfirmed = unconfirmed_app(&test.db, MALLORY, now_ms()).await;

    // A link of `email` with `on_link` wrong second factors counted, while Anna's app has
    // counted `on_app` wrong codes in the last minute: the answer to `code` with it, and what
    // the link and the app count afterwards.
    let give = |email: &'static str, on_link: i32, on_app: i32, code: String| {
        let test = &test;
        async move {
            let token = test.link_for(email).await;
            sqlx::query(
                "UPDATE magic_link_tokens SET second_factor_failures = $2 WHERE token_hash = $1",
            )
            .bind(&parse_token(&token).unwrap()[..])
            .bind(on_link)
            .execute(&test.db.pool)
            .await
            .unwrap();
            test.execute(&format!(
                "UPDATE totp_secrets SET failures = {on_app}, \
                     failures_since = CASE {on_app} WHEN 0 THEN NULL ELSE {}::bigint END \
                 WHERE confirmed_at IS NOT NULL",
                now_ms() - 60_000
            ))
            .await;
            let answer = verify(test, &token, Some(json!({"totp": code}))).await;
            let (on_link, voided_at, consumed_at, _) = link_row(test, &token).await;
            assert_eq!(consumed_at, None);
            let on_app: i32 = test
                .scalar("SELECT failures FROM totp_secrets WHERE confirmed_at IS NOT NULL")
                .await;
            (answer, token, on_link, voided_at.is_some(), on_app)
        }
    };
    let wrong = || wrong_code(&secret, now_ms());

    // The last one of its link.
    let mut bodies = Vec::new();
    for (email, code) in [
        (ANNA, wrong()),
        (ANNA, used.clone()),
        (MALLORY, totp_code(&unconfirmed, now_ms())),
    ] {
        let (answer, _, on_link, void, _) = give(email, 4, 0, code).await;
        assert_refused(&answer, LINK_VOID, "the link's last");
        assert_eq!(answer.json()["message"], VOID_MESSAGE);
        assert_eq!((on_link, void), (5, true));
        bodies.push(answer.body);
    }
    assert!(bodies.iter().all(|body| *body == bodies[0]));

    // The one that blocks the account's codes.
    let mut bodies = Vec::new();
    let mut open_link = String::new();
    for code in [wrong(), used.clone()] {
        let (answer, token, on_link, void, on_app) = give(ANNA, 0, 9, code).await;
        assert_refused(&answer, REJECTED, "the tenth wrong code");
        assert_eq!(answer.json()["message"], BLOCK_MESSAGE);
        assert_eq!((on_link, void, on_app), (1, false, 10));
        bodies.push(answer.body);
        open_link = token;
    }
    assert_eq!(bodies[0], bodies[1]);
    // It is the answer every code gets while the block lasts.
    let blocked = verify(&test, &open_link, Some(json!({"totp": wrong()}))).await;
    assert_eq!(blocked.body, bodies[0]);

    // Both at once: the page offers a new link, and the text says why a code will not help.
    let mut bodies = Vec::new();
    for code in [wrong(), used.clone()] {
        let (answer, _, on_link, void, on_app) = give(ANNA, 4, 9, code).await;
        assert_refused(&answer, LINK_VOID, "the link's last and the tenth");
        assert_eq!(answer.json()["message"], BLOCK_MESSAGE);
        assert_eq!((on_link, void, on_app), (5, true, 10));
        bodies.push(answer.body);
    }
    assert_eq!(bodies[0], bodies[1]);
    test.drop().await;
}

/// A link that is unknown, expired or used answers as it does without a second factor,
/// whatever is given with it: nothing is counted, and a right code given with it is not
/// taken.
#[tokio::test]
async fn a_dead_link_answers_as_ever_whatever_is_given_with_it() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    account_with_passkey(&test, ANNA).await;
    let secret = authenticator_app(&test.db, ANNA, now_ms()).await;
    let code = || json!({"totp": totp_code(&secret, now_ms())});
    let before = written(&test).await;

    let unknown = backend::auth::tokens::new_token().value;
    let answer = verify(&test, &unknown, Some(code())).await;
    assert_refused(&answer, (StatusCode::GONE, "link_invalid"), "unknown");

    let expired = test.link_for(ANNA).await;
    test.execute(&format!(
        "UPDATE magic_link_tokens SET expires_at = {}",
        now_ms()
    ))
    .await;
    let answer = verify(&test, &expired, Some(code())).await;
    assert_refused(&answer, (StatusCode::GONE, "link_expired"), "expired");
    assert_eq!(link_row(&test, &expired).await.0, 0);
    assert_eq!(written(&test).await, before);

    let used = test.link_for(ANNA).await;
    let answer = verify(&test, &used, Some(code())).await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text());
    let before = written(&test).await;
    // The next step's code, which nobody used yet.
    let next = json!({"totp": totp_code(&secret, now_ms() + STEP_MS)});
    let answer = verify(&test, &used, Some(next.clone())).await;
    assert_refused(&answer, (StatusCode::GONE, "link_used"), "used");
    assert_eq!(written(&test).await, before);
    let fresh = test.link_for(ANNA).await;
    let answer = verify(&test, &fresh, Some(next)).await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text());
    test.drop().await;
}

/// The code that confirmed the setup of an Authenticator-App is the code of a step that is
/// used: it does not log in. The code of the step after it does.
#[tokio::test]
async fn the_code_that_confirmed_the_app_does_not_log_in_and_the_next_one_does() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    test.login_by_link(ANNA).await;
    let secret = authenticator_app(&test.db, ANNA, now_ms()).await;
    let now = now_ms();
    // Confirmed with the code of this step, as the setup stores it.
    test.execute(&format!(
        "UPDATE totp_secrets SET last_used_step = {}",
        now / STEP_MS
    ))
    .await;
    let token = test.link_for(ANNA).await;
    let confirming = json!({"totp": totp_code(&secret, now)});
    let answer = verify(&test, &token, Some(confirming)).await;
    assert_refused(&answer, REJECTED, "the confirming code");
    let earlier = json!({"totp": totp_code(&secret, now - STEP_MS)});
    let answer = verify(&test, &token, Some(earlier)).await;
    assert_refused(&answer, REJECTED, "the code of the step before");
    let next = json!({"totp": totp_code(&secret, now + STEP_MS)});
    let answer = verify(&test, &token, Some(next)).await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text());
    test.drop().await;
}

/// A code given while the account's Authenticator-App is blocked is not looked at: also the
/// right one is refused, with the text that names the block, and neither the link nor the
/// account counts it. A passkey of the account logs in all the same.
#[tokio::test]
async fn a_code_given_while_the_app_is_blocked_is_refused_unchecked_and_a_passkey_still_logs_in() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let (_, mut key, _) = account_with_passkey(&test, ANNA).await;
    let secret = authenticator_app(&test.db, ANNA, now_ms()).await;
    test.execute(&format!(
        "UPDATE totp_secrets SET failures = 10, failures_since = {}",
        now_ms() - 60_000
    ))
    .await;
    let before = written(&test).await;
    let token = test.link_for(ANNA).await;
    for code in [totp_code(&secret, now_ms()), wrong_code(&secret, now_ms())] {
        // More often than a link takes wrong second factors.
        for _ in 0..6 {
            let answer = verify(&test, &token, Some(json!({"totp": code}))).await;
            assert_refused(&answer, REJECTED, "blocked");
            assert_eq!(answer.json()["message"], BLOCK_MESSAGE);
        }
    }
    assert_open(link_row(&test, &token).await, 0, "blocked codes");
    assert_eq!(written(&test).await, before);

    let proof = passkey_step(&test, &token, &mut key).await;
    let answer = verify(&test, &token, Some(proof)).await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text());
    // The passkey's login leaves the app's count alone.
    assert_eq!(
        test.scalar::<i32>("SELECT failures FROM totp_secrets")
            .await,
        10
    );
    test.drop().await;
}

/// The second factors an account has when its link is used are the ones that count, not those
/// it had when the page looked at the link: one added since is asked for, and without one
/// left the link alone logs in, whatever answer of a removed passkey comes with it.
#[tokio::test]
async fn second_factors_added_or_removed_after_the_page_looked_count_at_the_click() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let cookie = test.login_by_link(ANNA).await;
    let token = test.link_for(ANNA).await;
    assert_eq!(
        inspect(&test, &token).await.json()["second_factors"],
        json!([])
    );
    let mut key = authenticator();
    register(&test, &cookie, &mut key, "Handy").await;
    assert_refused(&verify(&test, &token, None).await, REQUIRED, "added since");
    assert_open(link_row(&test, &token).await, 0, "added since");

    // The page asks for the passkey, and the passkey goes before its answer arrives.
    assert_eq!(
        inspect(&test, &token).await.json()["second_factors"],
        json!(["Passkey"])
    );
    let proof = passkey_step(&test, &token, &mut key).await;
    test.execute("DELETE FROM webauthn_credentials").await;
    let answer = verify(&test, &token, Some(proof)).await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text());
    let new = answer.session_cookie().unwrap();
    assert_eq!(
        session_row(&test, &new).await,
        ("MagicLink".to_string(), None, false, None)
    );
    test.drop().await;
}

/// A link can end between the start of its passkey step and the passkey's answer: the answer
/// then says that the link expired, not that the ceremony or the passkey was wrong, and
/// nothing is counted.
#[tokio::test]
async fn a_link_that_expires_before_the_passkey_answers_says_so() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let (_, mut key, _) = account_with_passkey(&test, ANNA).await;
    let token = test.link_for(ANNA).await;
    let proof = passkey_step(&test, &token, &mut key).await;
    test.execute(&format!(
        "UPDATE magic_link_tokens SET expires_at = {}",
        now_ms()
    ))
    .await;
    let before = written(&test).await;
    let answer = verify(&test, &token, Some(proof)).await;
    assert_refused(&answer, (StatusCode::GONE, "link_expired"), "expired");
    assert_eq!(link_row(&test, &token).await.0, 0);
    assert_eq!(written(&test).await, before);
    assert_refused(
        &second_factor_start(&test, &token).await,
        (StatusCode::GONE, "link_expired"),
        "a start",
    );
    test.drop().await;
}

/// A link used in a browser that is logged in ends that browser's session only when it logs
/// in: a refused second factor leaves the session of the request's cookie as it is, the right
/// one replaces it and tells its open editors.
#[tokio::test]
async fn only_a_login_ends_the_session_of_the_requests_cookie() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let (_, mut key, _) = account_with_passkey(&test, ANNA).await;
    let old = test.login_by_link("alt@example.org").await;
    let old_id = test.session_id(&old).await;
    let mut revocations = test.state.auth.subscribe_revocations();
    let token = test.link_for(ANNA).await;

    // No second factor, a code for an account without an Authenticator-App, and a passkey's
    // answer to a ceremony nobody started.
    let refusals = [
        (None, REQUIRED),
        (Some(json!({"totp": "000000"})), REJECTED),
        (
            Some(given_passkey(&CeremonyId::generate().to_string(), {
                let (_, _, options) = fresh_ceremony(&test, ANNA).await;
                passkey_answer(&mut key, &options)
            })),
            CEREMONY_INVALID,
        ),
    ];
    for (second_factor, refusal) in refusals {
        let call = verify_call(&token, second_factor).cookie(&old);
        let answer = test.call(call.peer(&next_peer())).await;
        assert_refused(&answer, refusal, "with the old session's cookie");
        assert!(test.session(&old).await.is_some(), "the old session stays");
    }
    assert!(revocations.try_recv().is_err());

    let proof = passkey_step(&test, &token, &mut key).await;
    let call = verify_call(&token, Some(proof)).cookie(&old);
    let answer = test.call(call.peer(&next_peer())).await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text());
    let new = answer.session_cookie().unwrap();
    assert_ne!(new, old);
    assert!(test.session(&old).await.is_none());
    assert_eq!(test.session(&new).await.unwrap()["email"], ANNA);
    assert_eq!(revocations.try_recv().unwrap(), Revocation::Session(old_id));
    assert!(revocations.try_recv().is_err());
    test.drop().await;
}

/// The members row of a member whose account `user_id` has no login email, with `email` as
/// contact address: a link to that address asks for the board.
async fn member_without_login_email(test: &AuthTest, user_id: &str, email: &str) {
    sqlx::query("INSERT INTO users (_id) VALUES ($1)")
        .bind(user_id)
        .execute(&test.db.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO members (user_id, member_type, natural_person, name_passport, name_first, \
         name_last, address_street, address_number, address_zip, address_city, \
         address_country, email, start_time_ms, approved_charter, approved_privacy, above_18, \
         honorary) VALUES ($1, 'Active', true, 'Alex Beispiel', 'Alex', 'Beispiel', 'S', '1', \
         '86150', 'Augsburg', 'DE', $2, 1, true, true, true, false)",
    )
    .bind(user_id)
    .bind(email)
    .execute(&test.db.pool)
    .await
    .unwrap();
}

/// The passkey step of a link starts a ceremony for the passkeys of the link's account, bound
/// to the link: the browser gets the account's passkeys to ask, with user verification
/// required. A further start takes the earlier one's place, so a link has one ceremony at a
/// time, and the answer to a replaced one finds none. Starting uses nothing of the link up.
#[tokio::test]
async fn the_passkey_step_starts_a_ceremony_for_the_links_account_in_place_of_an_earlier_one() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let (cookie, mut phone, first) = account_with_passkey(&test, ANNA).await;
    let mut laptop = authenticator();
    let second = register(&test, &cookie, &mut laptop, "Laptop").await;
    account_with_passkey(&test, MALLORY).await;
    let token = test.link_for(ANNA).await;

    let start = second_factor_start(&test, &token).await;
    assert_eq!(start.status, StatusCode::OK, "{}", start.text());
    let start = start.json();
    let options = &start["options"];
    assert_eq!(options["rpId"], "queer-augsburg.de");
    assert_eq!(options["userVerification"], "required");
    assert!(options.get("mediation").is_none());
    assert_eq!(options["challenge"].as_str().unwrap().len(), 43);
    // Anna's two passkeys, oldest first, and nobody else's. The software authenticator's
    // passkeys have no transports, as most stored ones.
    assert_eq!(
        options["allowCredentials"],
        json!([
            {"type": "public-key", "id": first["rawId"]},
            {"type": "public-key", "id": second["rawId"]}
        ])
    );
    let ceremony_id = start["ceremony_id"].as_str().unwrap().to_string();
    let row: (String, bool, bool, bool, i64) = sqlx::query_as(
        "SELECT c.kind::text, c.session_id IS NULL, \
             c.user_id = (SELECT _id FROM users WHERE email = $2), \
             c.magic_link_token_id = (SELECT id FROM magic_link_tokens WHERE token_hash = $3), \
             c.expires_at - c.created_at \
         FROM webauthn_ceremonies c WHERE c._id = $1",
    )
    .bind(&ceremony_id)
    .bind(ANNA)
    .bind(&parse_token(&token).unwrap()[..])
    .fetch_one(&test.db.pool)
    .await
    .unwrap();
    assert_eq!(
        row,
        (
            "Authentication".to_string(),
            true,
            true,
            true,
            backend::auth::CEREMONY_LIFETIME_MS
        )
    );
    assert_open(link_row(&test, &token).await, 0, "after a start");

    // The next start replaces it.
    let earlier = given_passkey(&ceremony_id, passkey_answer(&mut phone, options));
    for _ in 0..3 {
        let next = second_factor_start(&test, &token).await.json();
        assert_ne!(next["ceremony_id"], ceremony_id.as_str());
        assert_ne!(next["options"]["challenge"], options["challenge"]);
    }
    assert_eq!(ceremonies(&test).await, 1);
    let answer = verify(&test, &token, Some(earlier)).await;
    assert_refused(&answer, CEREMONY_INVALID, "a replaced ceremony");
    assert_open(link_row(&test, &token).await, 0, "a replaced ceremony");

    // Either passkey answers the link's ceremony.
    let proof = passkey_step(&test, &token, &mut laptop).await;
    let answer = verify(&test, &token, Some(proof)).await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text());
    let cookie = answer.session_cookie().unwrap();
    assert_eq!(
        session_row(&test, &cookie).await.3.as_deref(),
        Some("Laptop")
    );
    test.drop().await;
}

/// A link that cannot be used answers the start of its passkey step as it answers a look at
/// it, and a link whose account has no passkey answers 400 `invalid_request`: no ceremony is
/// stored for either. A link that is purged takes its ceremony along.
#[tokio::test]
async fn the_passkey_step_of_a_dead_link_or_of_an_account_without_passkeys_starts_nothing() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let (_, mut key, _) = account_with_passkey(&test, ANNA).await;
    member_without_login_email(&test, "paar-1", "Paar@Example.org").await;
    test.login_by_link("ohne@example.org").await;
    test.login_by_link("app@example.org").await;
    authenticator_app(&test.db, "app@example.org", now_ms()).await;

    let unknown = backend::auth::tokens::new_token().value;
    let used = test.link_for(ANNA).await;
    let proof = passkey_step(&test, &used, &mut key).await;
    let login = verify(&test, &used, Some(proof)).await;
    assert_eq!(login.status, StatusCode::OK, "{}", login.text());
    let expired = test.link_for(ANNA).await;
    test.execute(&format!(
        "UPDATE magic_link_tokens SET expires_at = {} WHERE consumed_at IS NULL",
        now_ms()
    ))
    .await;
    let needs_board = test.link_for("paar@example.org").await;
    for (token, expected) in [
        (unknown.as_str(), (StatusCode::GONE, "link_invalid")),
        ("kurz", (StatusCode::GONE, "link_invalid")),
        (used.as_str(), (StatusCode::GONE, "link_used")),
        (expired.as_str(), (StatusCode::GONE, "link_expired")),
        (
            needs_board.as_str(),
            (StatusCode::CONFLICT, "account_needs_board"),
        ),
    ] {
        let looked_at = inspect(&test, token).await;
        assert_refused(&looked_at, expected, "inspect");
        let started = second_factor_start(&test, token).await;
        assert_refused(&started, expected, "start");
        assert_eq!(started.body, looked_at.body);
    }
    // A second factor given with a link that asks for the board changes nothing of that.
    let answer = verify(&test, &needs_board, Some(json!({"totp": "123456"}))).await;
    assert_refused(
        &answer,
        (StatusCode::CONFLICT, "account_needs_board"),
        "verify",
    );
    assert_open(link_row(&test, &needs_board).await, 0, "needs the board");

    // No passkey to ask: an address without an account, an account without a second factor,
    // and one with an Authenticator-App alone.
    for email in ["neu@example.org", "ohne@example.org", "app@example.org"] {
        let token = test.link_for(email).await;
        let started = second_factor_start(&test, &token).await;
        assert_refused(&started, INVALID_REQUEST, email);
        assert_open(link_row(&test, &token).await, 0, email);
    }
    assert_eq!(ceremonies(&test).await, 0);

    // A ceremony goes with its link.
    let token = test.link_for(ANNA).await;
    let started = second_factor_start(&test, &token).await;
    assert_eq!(started.status, StatusCode::OK, "{}", started.text());
    assert_eq!(ceremonies(&test).await, 1);
    let purged = test.db.purge_auth(now_ms() + 2 * 86_400_000).await.unwrap();
    assert!(purged.magic_links > 0);
    assert_eq!(ceremonies(&test).await, 0);
    test.drop().await;
}

/// The largest start of a passkey step: an account with the most passkeys, each with the
/// longest credential id a registration stores. What its ceremony row and its answer take is
/// the bound the ceremony purge is sized by (`DB::purge_ceremonies`).
#[tokio::test]
async fn the_largest_passkey_step_stays_within_its_bound() {
    use backend::auth::MAX_PASSKEYS;
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let cookie = test.login_by_link(ANNA).await;
    let mut key = authenticator();
    for _ in 0..MAX_PASSKEYS {
        let start = register_start(&test, &cookie).await.json();
        // Random, as an authenticator's are: the database compresses a repeated byte away.
        let id: Vec<u8> = (0..1023).map(|_| rand::random::<u8>()).collect();
        let credential = with_claimed_id(&create(&mut key, &start["options"]), &id);
        let ceremony = start["ceremony_id"].as_str().unwrap();
        let answer = register_finish(&test, &cookie, ceremony, credential, "Schlüssel").await;
        assert_eq!(answer.status, StatusCode::CREATED, "{}", answer.text());
    }
    let token = test.link_for(ANNA).await;
    let answer = second_factor_start(&test, &token).await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text());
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

async fn revoked(test: &AuthTest, cookie: &str) -> bool {
    sqlx::query_scalar("SELECT revoked_at IS NOT NULL FROM sessions WHERE token_hash = $1")
        .bind(&parse_token(cookie).unwrap()[..])
        .fetch_one(&test.db.pool)
        .await
        .unwrap()
}

/// A session that proved no second factor is no login while its account has one, whatever
/// made it: a link alone, as before the second factor existed or on an older server during a
/// way back, or a passkey alone, as the release with that login wrote it. No route knows it,
/// the editor's check ends it, and nothing moves its expiry on. The dev login's session and
/// one that proved a second factor are logins. Without a second factor on the account (an
/// unconfirmed Authenticator-App is none), the same rows are logins.
#[tokio::test]
async fn a_session_that_proved_no_second_factor_is_no_login_while_its_account_has_one() {
    use backend::auth::store::EditorSession;
    use backend::auth::SessionRef;
    use backend::types::SessionMethod;
    let Some(test) = AuthTest::with(|settings| settings.dev_enabled = true).await else {
        return;
    };
    let (proven, _key, _) = account_with_passkey(&test, ANNA).await;
    test.execute("UPDATE users SET capabilities = '{UpdateDocuments}'")
        .await;
    let by_link = session_without_second_factor(&test, ANNA, "MagicLink", None).await;
    let by_passkey = session_without_second_factor(&test, ANNA, "Passkey", Some("Handy")).await;
    let dev = test
        .call(Call::post("/api/auth/dev_login/", json!({"email": ANNA})))
        .await
        .session_cookie()
        .unwrap();
    let user: String = test.scalar("SELECT _id FROM users").await;
    // The editor's periodic check of the session, two minutes on (a session slides once a
    // minute): what it finds, and when the session was last seen afterwards.
    let editor_check = |cookie: &str, method: SessionMethod| {
        let cookie = cookie.to_string();
        let (test, user) = (&test, user.clone());
        async move {
            let id = test.session_id(&cookie).await;
            let session = SessionRef {
                id,
                created_at: 0,
                method,
                second_factor: None,
                expires_at: 0,
            };
            let at = now_ms() + 120_000;
            let found = test.db.editor_session(session, &user, at).await.unwrap();
            let seen: i64 = test
                .scalar(&format!(
                    "SELECT last_seen_at FROM sessions WHERE id = {id}"
                ))
                .await;
            (found, seen == at)
        }
    };

    // With the passkey on the account.
    assert_eq!(
        test.session(&proven).await.unwrap()["second_factor"],
        "Passkey"
    );
    let dev_session = test.session(&dev).await.expect("the dev login is a login");
    assert_eq!(dev_session["method"], "Dev");
    assert_eq!(dev_session["second_factor"], Value::Null);
    for (cookie, method, what) in [
        (&by_link, SessionMethod::MagicLink, "a link alone"),
        (&by_passkey, SessionMethod::Passkey, "a passkey alone"),
    ] {
        assert!(test.session(cookie).await.is_none(), "{what}");
        for path in ["/api/auth/passkeys/", "/api/get_own_user/"] {
            let answer = test.call(Call::get(path).cookie(cookie)).await;
            assert_eq!(answer.status, StatusCode::UNAUTHORIZED, "{what}: {path}");
        }
        let answer = test
            .call(Call::post("/api/auth/passkey_register_start/", json!({})).cookie(cookie))
            .await;
        assert_eq!(answer.code(), "no_session", "{what}");
        assert!(answer.clears_cookie(), "{what}");
        assert_eq!(
            editor_check(cookie, method).await,
            (EditorSession::Gone, false),
            "{what}"
        );
        assert!(
            !revoked(&test, cookie).await,
            "{what}: the row is as it was"
        );
    }
    assert_eq!(
        editor_check(&dev, SessionMethod::Dev).await,
        (EditorSession::Live, true)
    );

    // An Authenticator-App instead of the passkey: the same, once a code confirmed it.
    test.execute("DELETE FROM webauthn_credentials").await;
    unconfirmed_app(&test.db, ANNA, now_ms()).await;
    // Not confirmed: the account has no second factor, and every one of the rows is a
    // login. The row of a login by passkey alone is read with its method.
    assert!(test.session(&by_link).await.is_some());
    let old = test.session(&by_passkey).await.expect("a login again");
    assert_eq!(old["method"], "Passkey");
    assert_eq!(old["second_factor"], Value::Null);
    assert_eq!(
        editor_check(&by_link, SessionMethod::MagicLink).await,
        (EditorSession::Live, true)
    );
    test.execute("UPDATE totp_secrets SET confirmed_at = created_at, last_used_step = 1")
        .await;
    assert!(test.session(&by_link).await.is_none());
    assert!(test.session(&by_passkey).await.is_none());
    assert!(test.session(&dev).await.is_some());
    // The session that proved the passkey proved a second factor, whichever the account has
    // now.
    assert!(test.session(&proven).await.is_some());
    test.drop().await;
}

/// A session that is no login is still the session of its cookie where that one ends: a
/// logout with the cookie ends it, and so does a login in its browser, by a link or the dev
/// login. Left live, it would be a login again, without any second factor, once the account
/// has none. Whoever watches the session is told.
#[tokio::test]
async fn a_logout_and_a_login_end_the_cookies_session_also_when_it_is_no_login() {
    let Some(test) = AuthTest::with(|settings| settings.dev_enabled = true).await else {
        return;
    };
    let (_, mut key, _) = account_with_passkey(&test, ANNA).await;
    let mut revocations = test.state.auth.subscribe_revocations();
    let no_login = || async {
        let cookie = session_without_second_factor(&test, ANNA, "MagicLink", None).await;
        assert!(test.session(&cookie).await.is_none());
        assert!(!revoked(&test, &cookie).await);
        cookie
    };

    let cookie = no_login().await;
    let answer = test
        .call(Call::post("/api/auth/logout/", json!({})).cookie(&cookie))
        .await;
    assert_eq!(answer.status, StatusCode::NO_CONTENT, "{}", answer.text());
    assert!(answer.clears_cookie());
    assert!(revoked(&test, &cookie).await, "a logout");
    assert_eq!(
        revocations.try_recv().unwrap(),
        Revocation::Session(test.session_id(&cookie).await)
    );

    let cookie = no_login().await;
    let token = test.link_for(ANNA).await;
    let given = passkey_step(&test, &token, &mut key).await;
    let call = verify_call(&token, Some(given)).cookie(&cookie);
    let answer = test.call(call.peer(&next_peer())).await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text());
    assert!(revoked(&test, &cookie).await, "a login by link");
    assert_eq!(
        revocations.try_recv().unwrap(),
        Revocation::Session(test.session_id(&cookie).await)
    );

    let cookie = no_login().await;
    let answer = test
        .call(Call::post("/api/auth/dev_login/", json!({"email": ANNA})).cookie(&cookie))
        .await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text());
    assert!(revoked(&test, &cookie).await, "the dev login");
    assert_eq!(
        revocations.try_recv().unwrap(),
        Revocation::Session(test.session_id(&cookie).await)
    );
    assert!(revocations.try_recv().is_err());

    // A logout with the cookie of a session that ended, or of none, ends nothing.
    let answer = test
        .call(Call::post("/api/auth/logout/", json!({})).cookie(&cookie))
        .await;
    assert_eq!(answer.status, StatusCode::NO_CONTENT, "{}", answer.text());
    assert!(revocations.try_recv().is_err());
    test.drop().await;
}

/// The session that registers a passkey has proven it: its row says so from then on and
/// names the passkey. The account's other sessions that proved nothing end with the account's
/// first second factor, and their open editors are told at once. The passkey's mail goes out
/// as ever. A later passkey ends no session and changes nothing of what a session proved.
#[tokio::test]
async fn the_first_passkey_is_proven_by_its_session_and_ends_the_accounts_other_sessions() {
    use auth_support::PASSKEY_ADDED;
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let registering = test.login_by_link(ANNA).await;
    let elsewhere = test.login_by_link(ANNA).await;
    let another = test.login_by_link(ANNA).await;
    let bobs = test.login_by_link("bob@example.org").await;
    let mut ended = vec![
        Revocation::Session(test.session_id(&elsewhere).await),
        Revocation::Session(test.session_id(&another).await),
    ];
    let mut revocations = test.state.auth.subscribe_revocations();
    let mut key = authenticator();
    register(&test, &registering, &mut key, "Handy").await;

    assert_eq!(
        session_row(&test, &registering).await,
        (
            "MagicLink".to_string(),
            Some("Passkey".to_string()),
            false,
            Some("Handy".to_string())
        )
    );
    let body = test.session(&registering).await.expect("still a login");
    assert_eq!(body["second_factor"], "Passkey");
    assert!(test.session(&elsewhere).await.is_none());
    assert!(test.session(&another).await.is_none());
    assert!(revoked(&test, &elsewhere).await && revoked(&test, &another).await);
    assert!(test.session(&bobs).await.is_some());
    let mut told = Vec::new();
    while let Ok(revocation) = revocations.try_recv() {
        told.push(revocation);
    }
    let by_id = |revocation: &Revocation| match revocation {
        Revocation::Session(id) => *id,
        Revocation::User(_) => 0,
    };
    told.sort_by_key(by_id);
    ended.sort_by_key(by_id);
    assert_eq!(told, ended);
    let mail = test.mails_to(ANNA, PASSKEY_ADDED, 1).remove(0);
    assert!(mail.text.contains("der Passkey „Handy“ hinzugefügt"));

    // A second passkey: nobody is ended, and the session still names the first.
    let with_passkey = test
        .login_by_link_with(ANNA, Factor::Passkey(&mut key))
        .await;
    register(&test, &registering, &mut authenticator(), "Laptop").await;
    assert!(revocations.try_recv().is_err());
    assert!(test.session(&with_passkey).await.is_some());
    assert_eq!(
        session_row(&test, &registering).await.3.as_deref(),
        Some("Handy")
    );

    // A session whose login proved a code keeps saying so when it registers a passkey.
    test.login_by_link("carla@example.org").await;
    let secret = authenticator_app(&test.db, "carla@example.org", now_ms()).await;
    let by_code = test
        .login_by_link_with("carla@example.org", Factor::Totp(&secret))
        .await;
    register(&test, &by_code, &mut authenticator(), "Schlüssel").await;
    assert_eq!(
        session_row(&test, &by_code).await,
        (
            "MagicLink".to_string(),
            Some("Totp".to_string()),
            true,
            None
        )
    );
    test.drop().await;
}

/// Deleting an account's passkey also ends its sessions that proved no second factor. They
/// were no logins while the account had the passkey, and with its last second factor gone
/// they would be logins again: for whoever holds a session an older server made with the
/// mailbox alone.
#[tokio::test]
async fn deleting_the_last_passkey_also_ends_the_sessions_that_proved_no_second_factor() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let (proven, _key, _) = account_with_passkey(&test, ANNA).await;
    let by_link = session_without_second_factor(&test, ANNA, "MagicLink", None).await;
    let bobs = test.login_by_link("bob@example.org").await;
    assert!(test.session(&by_link).await.is_none());
    assert!(!revoked(&test, &by_link).await);
    let list = test
        .call(Call::get("/api/auth/passkeys/").cookie(&proven))
        .await
        .json();
    let id = list["passkeys"][0]["id"].clone();
    let mut revocations = test.state.auth.subscribe_revocations();

    let answer = test
        .call(
            Call::post("/api/auth/passkey_delete/", json!({"id": id}))
                .cookie(&proven)
                .peer(&next_peer()),
        )
        .await;
    assert_eq!(answer.status, StatusCode::NO_CONTENT, "{}", answer.text());
    // The session that set the passkey up proved it, and ends with it too.
    assert!(answer.clears_cookie());
    let mut told = Vec::new();
    while let Ok(revocation) = revocations.try_recv() {
        told.push(revocation);
    }
    assert_eq!(
        told,
        [
            Revocation::Session(test.session_id(&proven).await),
            Revocation::Session(test.session_id(&by_link).await)
        ]
    );
    // The account has no second factor now, and the session of the link alone is no login
    // all the same.
    assert_eq!(
        test.scalar::<i64>("SELECT count(*) FROM webauthn_credentials")
            .await,
        0
    );
    assert!(revoked(&test, &by_link).await);
    assert!(test.session(&by_link).await.is_none());
    assert!(test.session(&proven).await.is_none());
    assert!(test.session(&bobs).await.is_some());
    // The link alone logs in again.
    test.login_by_link(ANNA).await;
    test.drop().await;
}

/// A change of the account's second factors needs a full login of the last 15 minutes:
/// starting and finishing a registration and deleting a passkey answer 403 `reauth_required`
/// to a session whose login is older, whether the account has a second factor or not. A
/// session that proved none, on an account that has one, is no login for them at all.
/// Renaming a passkey changes no second factor and needs no fresh login.
#[tokio::test]
async fn a_change_of_the_second_factors_needs_a_fresh_full_login() {
    const REAUTH: (StatusCode, &str) = (StatusCode::FORBIDDEN, "reauth_required");
    let Some(test) = AuthTest::with(|settings| settings.dev_enabled = true).await else {
        return;
    };
    let delete = |cookie: &str, id: &Value| {
        let call = Call::post("/api/auth/passkey_delete/", json!({"id": id}));
        test.call(call.cookie(cookie).peer(&next_peer()))
    };
    let age = |cookie: &str, column: &str, minutes: i64| {
        let sql = format!(
            "UPDATE sessions SET {column} = {column} - {minutes} * 60000 WHERE token_hash = $1"
        );
        let hash = parse_token(cookie).unwrap();
        let pool = &test.db.pool;
        async move {
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .bind(&hash[..])
                .execute(pool)
                .await
                .unwrap();
        }
    };

    // An account without a second factor: the link's time counts.
    let link_only = test.login_by_link("ohne@example.org").await;
    age(&link_only, "created_at", 16).await;
    let answer = register_start(&test, &link_only).await;
    assert_refused(&answer, REAUTH, "an aged link, start");
    assert_eq!(
        answer.json()["message"],
        "Um einen Passkey oder die Authenticator-App einzurichten oder zu entfernen, musst du \
         dich in den letzten 15 Minuten angemeldet haben. Bitte melde dich neu an."
    );
    assert_refused(
        &delete(&link_only, &json!("unknown")).await,
        REAUTH,
        "an aged link, delete",
    );

    // An account with a passkey, and a login that proved it.
    let (setup, mut key, _) = account_with_passkey(&test, ANNA).await;
    let list = test
        .call(Call::get("/api/auth/passkeys/").cookie(&setup))
        .await
        .json();
    let id = list["passkeys"][0]["id"].clone();
    let aged = test
        .login_by_link_with(ANNA, Factor::Passkey(&mut key))
        .await;
    let ceremony = register_start(&test, &aged).await;
    assert_eq!(ceremony.status, StatusCode::OK, "{}", ceremony.text());
    let ceremony = ceremony.json();
    // The whole login is 16 minutes old.
    age(&aged, "created_at", 16).await;
    age(&aged, "second_factor_at", 16).await;
    test.execute("UPDATE webauthn_ceremonies SET created_at = created_at - 60000")
        .await;
    assert_refused(&register_start(&test, &aged).await, REAUTH, "aged, start");
    let credential = create(&mut authenticator(), &ceremony["options"]);
    let ceremony_id = ceremony["ceremony_id"].as_str().unwrap();
    let finish = register_finish(&test, &aged, ceremony_id, credential, "Zu spät").await;
    assert_refused(&finish, REAUTH, "aged, finish");
    assert_refused(&delete(&aged, &id).await, REAUTH, "aged, delete");
    // The second factor alone is older than that: no row of a login says so, and the rule
    // holds all the same.
    let old_factor = test
        .login_by_link_with(ANNA, Factor::Passkey(&mut key))
        .await;
    age(&old_factor, "second_factor_at", 16).await;
    assert_refused(
        &register_start(&test, &old_factor).await,
        REAUTH,
        "an old factor, start",
    );
    assert_refused(
        &delete(&old_factor, &id).await,
        REAUTH,
        "an old factor, delete",
    );
    assert_eq!(
        test.scalar::<i64>("SELECT count(*) FROM webauthn_credentials")
            .await,
        1,
        "nothing was added or deleted"
    );
    // Renaming needs none.
    let rename = Call::post(
        "/api/auth/passkey_rename/",
        json!({"id": id, "name": "Telefon"}),
    );
    let answer = test.call(rename.cookie(&aged).peer(&next_peer())).await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text());

    // A fresh session that proved nothing, on this account with a passkey: no login.
    let unproven = session_without_second_factor(&test, ANNA, "MagicLink", None).await;
    for answer in [
        register_start(&test, &unproven).await,
        register_finish(&test, &unproven, ceremony_id, json!({}), "Hintertür").await,
        delete(&unproven, &id).await,
    ] {
        assert_refused_as_no_session(&answer);
    }
    // The dev login is a full login also of an account with a second factor.
    let dev = test
        .call(Call::post("/api/auth/dev_login/", json!({"email": ANNA})))
        .await
        .session_cookie()
        .unwrap();
    let answer = register_start(&test, &dev).await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text());
    age(&dev, "created_at", 16).await;
    assert_refused(
        &register_start(&test, &dev).await,
        REAUTH,
        "an aged dev login",
    );

    // A fresh full login changes them.
    let fresh = test
        .login_by_link_with(ANNA, Factor::Passkey(&mut key))
        .await;
    register(&test, &fresh, &mut authenticator(), "Laptop").await;
    let answer = delete(&fresh, &id).await;
    assert_eq!(answer.status, StatusCode::NO_CONTENT, "{}", answer.text());
    test.drop().await;
}

/// 401 `no_session`, with the request's cookie removed.
#[track_caller]
fn assert_refused_as_no_session(answer: &Answer) {
    assert_eq!(
        (answer.status, answer.code().as_str()),
        (StatusCode::UNAUTHORIZED, "no_session"),
        "{}",
        answer.text()
    );
    assert!(answer.clears_cookie());
}
