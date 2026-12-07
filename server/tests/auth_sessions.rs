//! An account's own logins through the real router (`router::build`), as a browser calls
//! them: the list (`GET /api/auth/sessions/`), ending one of them by its id
//! (`POST /api/auth/session_revoke/`), and the device a login keeps on every path that makes
//! a session. What an open editor's socket sees of them is in `auth_ws.rs`, and a revoke
//! that runs against "überall abmelden" in `auth_second_factor_races.rs`.

#![forbid(unsafe_code)]

use axum::http::StatusCode;
use backend::auth::tokens::{new_token, parse_token};
use backend::auth::{now_ms, Revocation, SESSIONS_LISTED};
use serde_json::{json, Value};

mod auth_support;
mod db_support;
mod drop_guard;
use auth_support::passkeys::{authenticator, next_peer, register};
use auth_support::second_factor::{
    authenticator_app, authenticator_app_row, passkey_step, session_without_second_factor,
    totp_code, verify_call, Factor,
};
use auth_support::{revoke_call, told, Answer, AuthTest, Call};

const FIREFOX_ON_LINUX: &str =
    "Mozilla/5.0 (X11; Linux x86_64; rv:161.0) Gecko/20100101 Firefox/161.0";
const SAFARI_ON_AN_IPHONE: &str =
    "Mozilla/5.0 (iPhone; CPU iPhone OS 18_6 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like \
     Gecko) Version/26.0 Mobile/15E148 Safari/604.1";
const CHROME_ON_AN_ANDROID_TABLET: &str =
    "Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/158.0.0.0 \
     Safari/537.36";
const EDGE_ON_WINDOWS: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) \
     Chrome/158.0.0.0 Safari/537.36 Edg/158.0.0.0";

/// The body of the one answer to an id that names none of the caller's logins.
fn not_found() -> Value {
    json!({"code": "session_not_found", "message": "Diese Anmeldung gibt es nicht mehr."})
}

/// `GET /api/auth/sessions/` with the cookie: the list.
async fn listed(test: &AuthTest, cookie: &str) -> Vec<Value> {
    let answer = test
        .call(Call::get("/api/auth/sessions/").cookie(cookie))
        .await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text());
    assert!(answer.set_cookies().is_empty(), "the cookie stays");
    let body = answer.json();
    assert_eq!(body.as_object().unwrap().len(), 1, "{body}");
    body["sessions"].as_array().unwrap().clone()
}

/// The ids of a list, in its order.
fn ids(list: &[Value]) -> Vec<String> {
    list.iter()
        .map(|entry| entry["id"].as_str().unwrap().to_string())
        .collect()
}

/// The entries of a list that are `current`: their ids.
fn current(list: &[Value]) -> Vec<String> {
    list.iter()
        .filter(|entry| entry["current"] == json!(true))
        .map(|entry| entry["id"].as_str().unwrap().to_string())
        .collect()
}

/// The device of each entry of a list, in its order.
fn devices(list: &[Value]) -> Vec<Value> {
    list.iter().map(|entry| entry["device"].clone()).collect()
}

/// What the row of the cookie's session holds of its device.
async fn stored_device(
    test: &AuthTest,
    cookie: &str,
) -> (Option<String>, Option<String>, Option<String>) {
    let hash = parse_token(cookie).unwrap();
    sqlx::query_as(
        "SELECT device_browser, device_os, device_kind FROM sessions WHERE token_hash = $1",
    )
    .bind(&hash[..])
    .fetch_one(&test.db.pool)
    .await
    .unwrap()
}

fn device(browser: &str, os: &str, kind: &str) -> (Option<String>, Option<String>, Option<String>) {
    (
        Some(browser.to_string()),
        Some(os.to_string()),
        Some(kind.to_string()),
    )
}

/// A session of the account of `email` as a link alone makes it, written by SQL with the
/// times of the test's choice, live for a day: the cookie's value.
async fn stored_session(
    test: &AuthTest,
    email: &str,
    created_at: i64,
    last_seen_at: i64,
) -> String {
    let token = new_token();
    let stored = sqlx::query(
        "INSERT INTO sessions (token_hash, user_id, method, created_at, last_seen_at, \
             idle_expires_at, absolute_expires_at) \
         SELECT $1, _id, 'MagicLink', $3, $4, $5, $5 FROM users WHERE email = $2",
    )
    .bind(&token.hash[..])
    .bind(email)
    .bind(created_at)
    .bind(last_seen_at)
    .bind(now_ms() + 86_400_000)
    .execute(&test.db.pool)
    .await
    .unwrap()
    .rows_affected();
    assert_eq!(stored, 1, "{email} has an account");
    token.value
}

/// Every session's row as far as a request can change it, by id: when it ended, its last
/// activity and its idle expiry. Of the row of `caller`, whose own requests move it on once
/// it was last seen a minute ago (on a slow runner a test can take that long), only when it
/// ended.
async fn rows(test: &AuthTest, caller: &str) -> Vec<(i64, Option<i64>, Option<i64>, Option<i64>)> {
    sqlx::query_as(
        "SELECT id, revoked_at, \
             CASE WHEN token_hash <> $1 THEN last_seen_at END, \
             CASE WHEN token_hash <> $1 THEN idle_expires_at END \
         FROM sessions ORDER BY id",
    )
    .bind(&parse_token(caller).unwrap()[..])
    .fetch_all(&test.db.pool)
    .await
    .unwrap()
}

/// A link to `email` used by a request with the `User-Agent` header `user_agent` (none
/// without): the answer of the verify.
async fn verified(test: &AuthTest, email: &str, user_agent: Option<&[u8]>) -> Answer {
    let token = test.link_for(email).await;
    let mut call = verify_call(&token, None).peer(&next_peer());
    if let Some(user_agent) = user_agent {
        call = call.header_bytes("user-agent", user_agent);
    }
    test.call(call).await
}

/// [`verified`] for a link that logs in: the cookie's value.
async fn logged_in_with(test: &AuthTest, email: &str, user_agent: &str) -> String {
    let answer = verified(test, email, Some(user_agent.as_bytes())).await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text());
    answer.session_cookie().unwrap()
}

// the device of a login ---------------------------------------------------------------------

/// A login by the link alone keeps what its request's `User-Agent` header names, and nothing
/// of a request without one. A header that is no text, or longer than anything a browser
/// sends, logs in like any other: what can be read of it is kept.
#[tokio::test]
async fn a_login_by_link_keeps_the_device_of_its_request() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let email = "anna@example.org";
    let no_text_with_tokens =
        b"Mozilla/5.0 (X11; Linux x86_64; M\xfcnchen \xf0\x9f\x8f\xb3) Gecko/20100101 Firefox/161.0";
    let mut long_with_the_browser_first = FIREFOX_ON_LINUX.as_bytes().to_vec();
    long_with_the_browser_first.extend_from_slice(&[b'x'; 8192]);
    let mut long_with_the_browser_last = vec![b'x'; 8192];
    long_with_the_browser_last.extend_from_slice(FIREFOX_ON_LINUX.as_bytes());
    let firefox_on_linux = device("Firefox", "Linux", "Desktop");
    let nothing = (None, None, None);
    let cases: [(&str, Option<&[u8]>, _); 8] = [
        (
            "Firefox",
            Some(FIREFOX_ON_LINUX.as_bytes()),
            firefox_on_linux.clone(),
        ),
        (
            "Safari",
            Some(SAFARI_ON_AN_IPHONE.as_bytes()),
            device("Safari", "iOS", "Phone"),
        ),
        ("no header", None, nothing.clone()),
        ("an empty header", Some(b""), nothing.clone()),
        ("a tool", Some(b"curl/8.11.0"), nothing.clone()),
        (
            "no text",
            Some(no_text_with_tokens),
            firefox_on_linux.clone(),
        ),
        (
            "8 kB, the browser first",
            Some(&long_with_the_browser_first),
            firefox_on_linux,
        ),
        (
            "8 kB, the browser last",
            Some(&long_with_the_browser_last),
            nothing,
        ),
    ];
    for (what, user_agent, expected) in cases {
        let answer = verified(&test, email, user_agent).await;
        assert_eq!(answer.status, StatusCode::OK, "{what}: {}", answer.text());
        let cookie = answer.session_cookie().unwrap();
        assert_eq!(stored_device(&test, &cookie).await, expected, "{what}");
        let (browser, os, kind) = expected;
        let list = listed(&test, &cookie).await;
        assert_eq!(
            list[0]["device"],
            json!({"browser": browser, "os": os, "kind": kind}),
            "{what}"
        );
        assert_eq!(current(&list), [list[0]["id"].as_str().unwrap()], "{what}");
    }
    // Of a request with several such headers, the first counts.
    let token = test.link_for(email).await;
    let call = verify_call(&token, None)
        .peer(&next_peer())
        .header("user-agent", EDGE_ON_WINDOWS)
        .header("user-agent", SAFARI_ON_AN_IPHONE);
    let cookie = test.call(call).await.session_cookie().unwrap();
    assert_eq!(
        stored_device(&test, &cookie).await,
        device("Edge", "Windows", "Desktop")
    );
    // Nothing of a header is kept beside the three values: no column of a session holds
    // more text than they are.
    let longest: i32 = test
        .scalar("SELECT max(length(concat(device_browser, device_os, device_kind))) FROM sessions")
        .await;
    assert_eq!(longest, "FirefoxLinuxDesktop".len() as i32);
    test.drop().await;
}

/// A login with a second factor keeps the device like one by the link alone, whichever
/// factor it proves; and the session that registers the account's first passkey keeps the
/// device of its login, it only gains the factor.
#[tokio::test]
async fn a_login_with_a_second_factor_keeps_the_device_of_its_request() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let email = "anna@example.org";
    let registering = logged_in_with(&test, email, FIREFOX_ON_LINUX).await;
    let mut key = authenticator();
    register(&test, &registering, &mut key, "Handy").await;
    assert_eq!(
        stored_device(&test, &registering).await,
        device("Firefox", "Linux", "Desktop")
    );
    let secret = authenticator_app(&test, &registering).await;

    let token = test.link_for(email).await;
    let proof = passkey_step(&test, &token, &mut key).await;
    let with_the_passkey = verify_call(&token, Some(proof))
        .peer(&next_peer())
        .header("user-agent", SAFARI_ON_AN_IPHONE);
    let with_the_passkey = test.call(with_the_passkey).await;
    assert_eq!(with_the_passkey.status, StatusCode::OK);
    let with_the_passkey = with_the_passkey.session_cookie().unwrap();

    let token = test.link_for(email).await;
    let code = json!({"totp": totp_code(&secret, now_ms())});
    let with_a_code = verify_call(&token, Some(code))
        .peer(&next_peer())
        .header("user-agent", CHROME_ON_AN_ANDROID_TABLET);
    let with_a_code = test.call(with_a_code).await;
    assert_eq!(with_a_code.status, StatusCode::OK, "{}", with_a_code.text());
    let with_a_code = with_a_code.session_cookie().unwrap();

    // A login without the header, with a factor.
    let without_a_header = test
        .login_by_link_with(email, Factor::Passkey(&mut key))
        .await;

    assert_eq!(
        stored_device(&test, &with_the_passkey).await,
        device("Safari", "iOS", "Phone")
    );
    assert_eq!(
        stored_device(&test, &with_a_code).await,
        device("Chrome", "Android", "Tablet")
    );
    assert_eq!(
        stored_device(&test, &without_a_header).await,
        (None, None, None)
    );
    let list = listed(&test, &without_a_header).await;
    let shown: Vec<(Value, Value, Value)> = list
        .iter()
        .map(|entry| {
            (
                entry["second_factor"].clone(),
                entry["device"]["browser"].clone(),
                entry["device"]["kind"].clone(),
            )
        })
        .collect();
    assert_eq!(
        shown,
        [
            (json!("Passkey"), json!(null), json!(null)),
            (json!("Totp"), json!("Chrome"), json!("Tablet")),
            (json!("Passkey"), json!("Safari"), json!("Phone")),
            (json!("Passkey"), json!("Firefox"), json!("Desktop")),
        ]
    );
    test.drop().await;
}

/// The dev login keeps the device like every other login.
#[tokio::test]
async fn the_dev_login_keeps_the_device_of_its_request() {
    let Some(test) = AuthTest::with(|s| s.dev_enabled = true).await else {
        return;
    };
    let dev_login = || Call::post("/api/auth/dev_login/", json!({"email": "dev@example.org"}));
    let with = test
        .call(dev_login().header("user-agent", EDGE_ON_WINDOWS))
        .await;
    assert_eq!(with.status, StatusCode::OK, "{}", with.text());
    let with = with.session_cookie().unwrap();
    let without = test.call(dev_login()).await.session_cookie().unwrap();
    assert_eq!(
        stored_device(&test, &with).await,
        device("Edge", "Windows", "Desktop")
    );
    assert_eq!(stored_device(&test, &without).await, (None, None, None));
    assert_eq!(
        devices(&listed(&test, &without).await),
        [
            json!({"browser": null, "os": null, "kind": null}),
            json!({"browser": "Edge", "os": "Windows", "kind": "Desktop"}),
        ]
    );
    test.drop().await;
}

// the list ----------------------------------------------------------------------------------

/// A person sees their own logins and nobody else's, the one of the request marked, the
/// newest first right after its login. An entry holds what the contract names and nothing
/// more: no token, no hash of one, not the row's number, no text of a request header.
#[tokio::test]
async fn a_person_sees_their_own_logins_and_which_of_them_is_this_one() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let laptop = logged_in_with(&test, "anna@example.org", FIREFOX_ON_LINUX).await;
    let phone = logged_in_with(&test, "anna@example.org", SAFARI_ON_AN_IPHONE).await;
    let bob = logged_in_with(&test, "bob@example.org", EDGE_ON_WINDOWS).await;
    let (laptop_id, phone_id, bob_id) = (
        test.session_public_id(&laptop).await,
        test.session_public_id(&phone).await,
        test.session_public_id(&bob).await,
    );

    let on_the_phone = listed(&test, &phone).await;
    assert_eq!(ids(&on_the_phone), [phone_id.clone(), laptop_id.clone()]);
    assert_eq!(current(&on_the_phone), [phone_id.as_str()]);
    // The laptop's own request may move it on and ahead of the phone (once it was last seen a
    // minute ago, which a slow runner can reach): the order is the other tests'.
    let answer = test
        .call(Call::get("/api/auth/sessions/").cookie(&laptop))
        .await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text());
    let on_the_laptop = answer.json()["sessions"].as_array().unwrap().clone();
    let mut listed_ids = ids(&on_the_laptop);
    listed_ids.sort();
    let mut both = [phone_id.clone(), laptop_id.clone()];
    both.sort();
    assert_eq!(listed_ids, both);
    assert_eq!(current(&on_the_laptop), [laptop_id.as_str()]);
    let bobs = listed(&test, &bob).await;
    assert_eq!(ids(&bobs), [bob_id.as_str()]);
    assert_eq!(current(&bobs), [bob_id]);

    // Each entry, key by key, against its row, which no request moved on since the list.
    let entry_of = |id: &str| {
        on_the_laptop
            .iter()
            .find(|entry| entry["id"] == json!(id))
            .unwrap()
    };
    for (cookie, entry, user_agent, shown) in [
        (
            &phone,
            entry_of(&phone_id),
            SAFARI_ON_AN_IPHONE,
            json!({"browser": "Safari", "os": "iOS", "kind": "Phone"}),
        ),
        (
            &laptop,
            entry_of(&laptop_id),
            FIREFOX_ON_LINUX,
            json!({"browser": "Firefox", "os": "Linux", "kind": "Desktop"}),
        ),
    ] {
        let hash = parse_token(cookie).unwrap();
        let (row_id, id, created_at, last_seen_at): (i64, String, i64, i64) = sqlx::query_as(
            "SELECT id, public_id::text, created_at, last_seen_at FROM sessions \
             WHERE token_hash = $1",
        )
        .bind(&hash[..])
        .fetch_one(&test.db.pool)
        .await
        .unwrap();
        assert_eq!(
            entry,
            &json!({
                "id": id,
                "current": cookie == &laptop,
                "created_at": created_at,
                "last_seen_at": last_seen_at,
                "method": "MagicLink",
                "second_factor": null,
                "device": shown,
            })
        );
        assert_eq!(uuid::Uuid::parse_str(&id).unwrap().get_version_num(), 4);
        assert_ne!(id, row_id.to_string());
        assert!(entry
            .as_object()
            .unwrap()
            .values()
            .all(|value| value != &json!(row_id) && value != &json!(row_id.to_string())));
        // Nowhere in the answer: the cookie, its hash in the spellings a hash has, the
        // header the device was read from.
        let text = answer.text();
        let hex: String = hash.iter().map(|byte| format!("{byte:02x}")).collect();
        use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
        use base64::Engine;
        for secret in [
            cookie.clone(),
            hex,
            STANDARD.encode(hash),
            URL_SAFE_NO_PAD.encode(hash),
            user_agent.to_string(),
            "Mozilla".to_string(),
        ] {
            assert!(!text.contains(&secret), "{secret}");
        }
    }
    test.drop().await;
}

/// The order: the most recent activity first; of sessions seen at the same moment the one
/// that logged in last; and of those that also logged in at one moment the one made last.
#[tokio::test]
async fn the_list_is_ordered_by_the_last_activity_then_by_the_login() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let email = "anna@example.org";
    let here = test.login_by_link(email).await;
    // A moment the requests of the list never move the calling session on from, however slow
    // the runner: they write a session only once it was last seen a minute ago, and this is
    // an hour ahead.
    let seen = now_ms() + 3_600_000;
    let here_id = test.session_public_id(&here).await;
    test.execute(&format!(
        "UPDATE sessions SET last_seen_at = {seen}, created_at = {}",
        seen - 9000
    ))
    .await;
    let mut id_of = Vec::new();
    for created_at in [seen - 5000, seen - 3000, seen - 3000, seen - 4000] {
        let cookie = stored_session(&test, email, created_at, seen).await;
        id_of.push(test.session_public_id(&cookie).await);
    }
    // All seen at one moment: by the login, newest first; the two of one moment by the row,
    // the later one first; the calling session, the oldest login, last.
    let expected = [
        id_of[2].clone(),
        id_of[1].clone(),
        id_of[3].clone(),
        id_of[0].clone(),
        here_id.clone(),
    ];
    let list = listed(&test, &here).await;
    assert_eq!(ids(&list), expected);
    assert_eq!(current(&list), [here_id.as_str()]);
    // Activity comes before the login's age: the oldest login, seen last, is first.
    test.execute(&format!(
        "UPDATE sessions SET last_seen_at = {} WHERE public_id = '{}'",
        seen + 1,
        id_of[0]
    ))
    .await;
    assert_eq!(
        ids(&listed(&test, &here).await),
        [
            id_of[0].clone(),
            id_of[2].clone(),
            id_of[1].clone(),
            id_of[3].clone(),
            here_id,
        ]
    );
    test.drop().await;
}

/// Only logins are listed: no session that was ended or has expired, and none that proved
/// no second factor while the account has one. Such a session is back in the list once the
/// account has no second factor: the list asks what the login asks.
#[tokio::test]
async fn sessions_that_ended_or_are_no_login_are_not_listed() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let email = "anna@example.org";
    let here = test.login_by_link(email).await;
    let logged_out = test.login_by_link(email).await;
    let expired = test.login_by_link(email).await;
    let elsewhere = test.login_by_link(email).await;
    let answer = test
        .call(Call::post("/api/auth/logout/", json!({})).cookie(&logged_out))
        .await;
    assert_eq!(answer.status, StatusCode::NO_CONTENT);
    test.execute(&format!(
        "UPDATE sessions SET idle_expires_at = {} WHERE public_id = '{}'",
        now_ms() - 1,
        test.session_public_id(&expired).await
    ))
    .await;
    let (here_id, elsewhere_id) = (
        test.session_public_id(&here).await,
        test.session_public_id(&elsewhere).await,
    );
    let list = listed(&test, &elsewhere).await;
    assert_eq!(ids(&list), [elsewhere_id.clone(), here_id.clone()]);

    // The account gains a second factor: its sessions that proved none are no logins, and
    // the list of the one that proves it holds none of them.
    let secret = authenticator_app_row(&test.db, email, now_ms()).await;
    for unproven in [&here, &elsewhere] {
        let answer = test
            .call(Call::get("/api/auth/sessions/").cookie(unproven))
            .await;
        assert_eq!(
            (answer.status, answer.code()),
            (StatusCode::UNAUTHORIZED, "no_session".to_string())
        );
        assert!(answer.clears_cookie());
    }
    let proven = test.login_by_link_with(email, Factor::Totp(&secret)).await;
    let proven_id = test.session_public_id(&proven).await;
    let list = listed(&test, &proven).await;
    assert_eq!(ids(&list), [proven_id.as_str()]);
    assert_eq!(list[0]["second_factor"], "Totp");
    let live: i64 = test
        .scalar(&format!(
            "SELECT count(*) FROM sessions s WHERE session_live(s, {})",
            now_ms()
        ))
        .await;
    assert_eq!(live, 3, "the two that proved nothing are live rows");

    // Without the factor they are logins again, and listed.
    test.execute("DELETE FROM totp_secrets").await;
    assert_eq!(
        ids(&listed(&test, &proven).await),
        [proven_id, elsewhere_id, here_id]
    );
    test.drop().await;
}

/// Each login shows how it was made: the method, and the second factor it proved after the
/// link, which a session that registers the account's first passkey gains by that. The dev
/// login is a login without one, also of an account that has a second factor.
#[tokio::test]
async fn a_login_shows_its_method_and_the_second_factor_it_proved() {
    let Some(test) = AuthTest::with(|s| s.dev_enabled = true).await else {
        return;
    };
    let shown = |list: &[Value]| -> Vec<(String, Value)> {
        list.iter()
            .map(|entry| {
                (
                    entry["method"].as_str().unwrap().to_string(),
                    entry["second_factor"].clone(),
                )
            })
            .collect()
    };
    let dev_login = |email: &str| Call::post("/api/auth/dev_login/", json!({"email": email}));

    // An account without a second factor: the link alone, the dev login, and a session of a
    // release that logged in by a passkey alone.
    let carl = "carl@example.org";
    let by_link = test.login_by_link(carl).await;
    session_without_second_factor(&test, carl, "Passkey", None).await;
    let by_dev = test.call(dev_login(carl)).await.session_cookie().unwrap();
    assert_eq!(
        shown(&listed(&test, &by_dev).await),
        [
            ("Dev".to_string(), json!(null)),
            ("Passkey".to_string(), json!(null)),
            ("MagicLink".to_string(), json!(null)),
        ]
    );
    assert_eq!(listed(&test, &by_link).await.len(), 3);

    // An account with both factors.
    let dora = "dora@example.org";
    let registering = test.login_by_link(dora).await;
    assert_eq!(
        shown(&listed(&test, &registering).await),
        [("MagicLink".to_string(), json!(null))]
    );
    let mut key = authenticator();
    register(&test, &registering, &mut key, "Handy").await;
    assert_eq!(
        shown(&listed(&test, &registering).await),
        [("MagicLink".to_string(), json!("Passkey"))]
    );
    let secret = authenticator_app(&test, &registering).await;
    test.login_by_link_with(dora, Factor::Totp(&secret)).await;
    test.login_by_link_with(dora, Factor::Passkey(&mut key))
        .await;
    // Live, and no login: it proved nothing.
    session_without_second_factor(&test, dora, "MagicLink", None).await;
    let by_dev = test.call(dev_login(dora)).await.session_cookie().unwrap();
    assert_eq!(
        shown(&listed(&test, &by_dev).await),
        [
            ("Dev".to_string(), json!(null)),
            ("MagicLink".to_string(), json!("Passkey")),
            ("MagicLink".to_string(), json!("Totp")),
            ("MagicLink".to_string(), json!("Passkey")),
        ]
    );
    test.drop().await;
}

/// A login in a browser that had a session ends that session: the list holds one login of
/// that browser, the new one.
#[tokio::test]
async fn a_login_in_a_browser_that_had_a_session_lists_one_session() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let email = "anna@example.org";
    let before = test.login_by_link(email).await;
    let token = test.link_for(email).await;
    let answer = test.call(verify_call(&token, None).cookie(&before)).await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text());
    let after = answer.session_cookie().unwrap();
    let list = listed(&test, &after).await;
    assert_eq!(ids(&list), [test.session_public_id(&after).await]);
    assert_eq!(test.scalar::<i64>("SELECT count(*) FROM sessions").await, 2);
    test.drop().await;
}

/// A session from before the device was kept, or of a server that does not keep it, has
/// none: three nulls. And a text in a row that this server does not know (a later release
/// may know more browsers and systems) reads as null, each column by itself.
#[tokio::test]
async fn a_session_without_a_device_or_with_an_unknown_one_gives_nulls() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let email = "anna@example.org";
    let here = logged_in_with(&test, email, FIREFOX_ON_LINUX).await;
    // Each older than the one before, so the list has them in this order.
    let hour_ago = now_ms() - 3_600_000;
    let from_before = stored_session(&test, email, hour_ago, hour_ago).await;
    let of_a_later_release = stored_session(&test, email, hour_ago - 1, hour_ago - 1).await;
    let half_known = stored_session(&test, email, hour_ago - 2, hour_ago - 2).await;
    for (cookie, values) in [
        (&of_a_later_release, "'Ladybird', 'HarmonyOS', 'Tablet'"),
        (&half_known, "'chrome', 'macOS', NULL"),
    ] {
        test.execute(&format!(
            "UPDATE sessions SET (device_browser, device_os, device_kind) = ({values}) \
             WHERE public_id = '{}'",
            test.session_public_id(cookie).await
        ))
        .await;
    }
    assert_eq!(stored_device(&test, &from_before).await, (None, None, None));
    assert_eq!(
        devices(&listed(&test, &here).await),
        [
            json!({"browser": "Firefox", "os": "Linux", "kind": "Desktop"}),
            json!({"browser": null, "os": null, "kind": null}),
            json!({"browser": null, "os": null, "kind": "Tablet"}),
            json!({"browser": null, "os": "macOS", "kind": null}),
        ]
    );
    test.drop().await;
}

/// An account with more logins than the list holds sees the most recently active ones, and
/// among them always the one of the request, however long ago it was seen. "Überall
/// abmelden" ends the ones the list does not show too.
#[tokio::test]
async fn more_logins_than_the_list_holds_list_the_latest_and_the_one_of_the_request() {
    assert_eq!(SESSIONS_LISTED, 100);
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let email = "anna@example.org";
    let here = test.login_by_link(email).await;
    let here_id = test.session_public_id(&here).await;
    // 120 more, each seen a millisecond after the one before and all after this one, also
    // after any moment the list's request moves this one on to: an hour ahead.
    let seen = now_ms() + 3_600_000;
    test.execute(&format!(
        "INSERT INTO sessions (token_hash, user_id, method, created_at, last_seen_at, \
             idle_expires_at, absolute_expires_at) \
         SELECT sha256(n::text::bytea), _id, 'MagicLink', {seen}, {seen} + n, {seen} + 86400000, \
             {seen} + 86400000 \
         FROM users, generate_series(1, 120) AS n WHERE email = '{email}'"
    ))
    .await;
    let latest: Vec<String> = sqlx::query_scalar(
        "SELECT public_id::text FROM sessions WHERE token_hash <> $1 \
         ORDER BY last_seen_at DESC LIMIT 99",
    )
    .bind(&parse_token(&here).unwrap()[..])
    .fetch_all(&test.db.pool)
    .await
    .unwrap();
    let mut expected = latest;
    expected.push(here_id.clone());
    let list = listed(&test, &here).await;
    assert_eq!(list.len(), 100);
    assert_eq!(ids(&list), expected);
    assert_eq!(current(&list), [here_id]);

    let answer = test
        .call(Call::post("/api/auth/logout_all/", json!({})).cookie(&here))
        .await;
    assert_eq!(answer.status, StatusCode::NO_CONTENT);
    let live: i64 = test
        .scalar("SELECT count(*) FROM sessions WHERE revoked_at IS NULL")
        .await;
    assert_eq!(live, 0);
    test.drop().await;
}

/// The list is for a login: without a session 401 `no_session`, and a cookie that names no
/// login is removed. A session that ended between the request's lookup and the list's
/// statement gets the same answer, never a list without its own entry.
#[tokio::test]
async fn the_list_needs_a_session() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let email = "anna@example.org";
    let here = test.login_by_link(email).await;
    let ended = test.login_by_link(email).await;
    let hash = parse_token(&ended).unwrap();
    let (session, user) = test
        .db
        .session_by_token_hash(&hash, now_ms())
        .await
        .unwrap()
        .unwrap();
    let found = test.db.sessions_of(&user, session, now_ms()).await.unwrap();
    assert_eq!(found.map(|sessions| sessions.len()), Some(2));
    test.call(Call::post("/api/auth/logout/", json!({})).cookie(&ended))
        .await;
    // What the handler gets for a session that ended since its lookup.
    let found = test.db.sessions_of(&user, session, now_ms()).await.unwrap();
    assert_eq!(found, None);

    let answer = test.call(Call::get("/api/auth/sessions/")).await;
    assert_eq!(
        (answer.status, answer.code()),
        (StatusCode::UNAUTHORIZED, "no_session".to_string())
    );
    assert!(answer.set_cookies().is_empty(), "nothing to remove");
    for dead in [ended.as_str(), "garbage"] {
        let answer = test
            .call(Call::get("/api/auth/sessions/").cookie(dead))
            .await;
        assert_eq!(
            (answer.status, answer.code()),
            (StatusCode::UNAUTHORIZED, "no_session".to_string()),
            "{dead}"
        );
        assert!(answer.clears_cookie(), "{dead}");
    }
    assert_eq!(listed(&test, &here).await.len(), 1);
    test.drop().await;
}

// ending one login --------------------------------------------------------------------------

/// Ending a login by its id ends that session and no other, tells the running server of it,
/// and leaves the caller's cookie alone. The second time, the id names no login any more.
#[tokio::test]
async fn ending_a_login_ends_exactly_that_one_once() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let here = test.login_by_link("anna@example.org").await;
    let there = test.login_by_link("anna@example.org").await;
    let third = test.login_by_link("anna@example.org").await;
    let bob = test.login_by_link("bob@example.org").await;
    let there_id = test.session_public_id(&there).await;
    let there_row = test.session_id(&there).await;
    let before = rows(&test, &here).await;
    let mut revocations = test.state.auth.subscribe_revocations();

    let started = now_ms();
    let answer = test.call(revoke_call(&here, &there_id)).await;
    assert_eq!(answer.status, StatusCode::NO_CONTENT, "{}", answer.text());
    assert!(answer.body.is_empty());
    assert!(
        answer.set_cookies().is_empty(),
        "the caller stays logged in"
    );
    assert_eq!(told(&mut revocations), [Revocation::Session(there_row)]);
    let after = rows(&test, &here).await;
    for (before, after) in before.iter().zip(&after) {
        if before.0 == there_row {
            let ended_at = after.1.expect("ended");
            assert!((started..=now_ms()).contains(&ended_at), "{ended_at}");
            assert_eq!((before.2, before.3), (after.2, after.3));
        } else {
            assert_eq!(before, after);
        }
    }
    assert!(test.session(&there).await.is_none());
    for cookie in [&here, &third, &bob] {
        assert!(test.session(cookie).await.is_some());
    }
    // Both left, in whichever order: the caller's requests may have moved it ahead.
    let mut left = ids(&listed(&test, &here).await);
    left.sort();
    let mut expected = [
        test.session_public_id(&third).await,
        test.session_public_id(&here).await,
    ];
    expected.sort();
    assert_eq!(left, expected);

    // Again: one answer for an id that names no login, and nothing happens.
    let ended = rows(&test, &here).await;
    let answer = test.call(revoke_call(&here, &there_id)).await;
    assert_eq!(answer.status, StatusCode::NOT_FOUND);
    assert_eq!(answer.json(), not_found());
    assert!(answer.set_cookies().is_empty());
    assert_eq!(told(&mut revocations), []);
    assert_eq!(rows(&test, &here).await, ended);
    test.drop().await;
}

/// An id that names none of the caller's logins gets one and the same answer, whatever it
/// is instead: unknown, another account's, of a session that was ended or has expired, or
/// of one that is live and no login. Nothing is written, nothing is told to the running
/// server, and the cookie stays.
#[tokio::test]
async fn an_id_that_names_none_of_the_callers_logins_gets_one_answer_and_ends_nothing() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let email = "anna@example.org";
    let first = test.login_by_link(email).await;
    let logged_out = test.login_by_link(email).await;
    let expired = test.login_by_link(email).await;
    let bob = test.login_by_link("bob@example.org").await;
    test.call(Call::post("/api/auth/logout/", json!({})).cookie(&logged_out))
        .await;
    test.execute(&format!(
        "UPDATE sessions SET idle_expires_at = {} WHERE public_id = '{}'",
        now_ms() - 1,
        test.session_public_id(&expired).await
    ))
    .await;
    // The account gets a second factor: `first` is live and no login from here on, and
    // `here` proves the factor.
    let secret = authenticator_app_row(&test.db, email, now_ms()).await;
    let here = test.login_by_link_with(email, Factor::Totp(&secret)).await;
    assert!(test.session(&first).await.is_none());
    let unknown = uuid::Uuid::new_v4().to_string();
    let cases = [
        ("unknown", unknown),
        ("another account's", test.session_public_id(&bob).await),
        ("logged out", test.session_public_id(&logged_out).await),
        ("expired", test.session_public_id(&expired).await),
        ("no login", test.session_public_id(&first).await),
    ];
    let before = rows(&test, &here).await;
    let mut revocations = test.state.auth.subscribe_revocations();
    let mut answers = Vec::new();
    for (what, id) in &cases {
        let answer = test.call(revoke_call(&here, id)).await;
        assert_eq!(answer.status, StatusCode::NOT_FOUND, "{what}");
        assert_eq!(answer.json(), not_found(), "{what}");
        assert!(answer.set_cookies().is_empty(), "{what}");
        assert_eq!(told(&mut revocations), [], "{what}");
        answers.push((answer.status, answer.body.clone(), answer.headers.len()));
    }
    assert!(answers.iter().all(|answer| answer == &answers[0]));
    assert_eq!(rows(&test, &here).await, before);
    // Bob's session and the caller's are what they were.
    assert!(test.session(&bob).await.is_some());
    assert!(test.session(&here).await.is_some());
    // Bob cannot end the caller's either.
    let answer = test
        .call(revoke_call(&bob, &test.session_public_id(&here).await))
        .await;
    assert_eq!(answer.json(), not_found());
    assert!(test.session(&here).await.is_some());
    test.drop().await;
}

/// A body that names no id is not the route's: 400 `invalid_request`, and nothing is ended.
#[tokio::test]
async fn a_body_without_an_id_of_the_apis_kind_is_refused() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let here = test.login_by_link("anna@example.org").await;
    let there = test.login_by_link("anna@example.org").await;
    let there_id = test.session_public_id(&there).await;
    let there_row = test.session_id(&there).await;
    let before = rows(&test, &here).await;
    let mut revocations = test.state.auth.subscribe_revocations();
    let route = "/api/auth/session_revoke/";
    let calls = [
        ("a number", Call::post(route, json!({"id": there_row}))),
        (
            "the row's number",
            Call::post(route, json!({"id": there_row.to_string()})),
        ),
        ("empty", Call::post(route, json!({"id": ""}))),
        ("no uuid", Call::post(route, json!({"id": "not-an-id"}))),
        (
            "a uuid and more",
            Call::post(route, json!({"id": format!("{there_id}0")})),
        ),
        (
            "a uuid in spaces",
            Call::post(route, json!({"id": format!(" {there_id} ")})),
        ),
        ("null", Call::post(route, json!({"id": null}))),
        ("a list", Call::post(route, json!({"id": [there_id]}))),
        ("missing", Call::post(route, json!({}))),
        (
            "another field",
            Call::post(route, json!({"session": there_id})),
        ),
        ("no object", Call::post(route, json!(there_id))),
        ("no JSON", Call::post(route, json!({})).raw_body("{")),
        ("no body", Call::post(route, json!({})).raw_body("")),
        (
            "no JSON content type",
            Call::post(route, json!({}))
                .raw_body(&json!({"id": there_id}).to_string())
                .header("content-type", "text/plain"),
        ),
    ];
    for (what, call) in calls {
        let answer = test.call(call.cookie(&here)).await;
        assert_eq!(
            (answer.status, answer.code()),
            (StatusCode::BAD_REQUEST, "invalid_request".to_string()),
            "{what}"
        );
        assert!(answer.set_cookies().is_empty(), "{what}");
    }
    assert_eq!(told(&mut revocations), []);
    assert_eq!(rows(&test, &here).await, before);
    // A GET is no route of the login.
    let answer = test.call(Call::get(route).cookie(&here)).await;
    assert_eq!(
        (answer.status, answer.code()),
        (StatusCode::BAD_REQUEST, "invalid_request".to_string())
    );
    // The session is refused before the body: without one, a body that is none is 401.
    let answer = test.call(Call::post(route, json!({})).raw_body("{")).await;
    assert_eq!(answer.code(), "no_session");
    // The id in capitals: the same UUID, so the same login.
    let answer = test
        .call(revoke_call(&here, &there_id.to_uppercase()))
        .await;
    assert_eq!(answer.status, StatusCode::NO_CONTENT, "{}", answer.text());
    assert_eq!(told(&mut revocations), [Revocation::Session(there_row)]);
    test.drop().await;
}

/// Ending a login needs a login, and the website as the request's origin like every POST:
/// without a session 401, with a cookie that names no login also its removal; without the
/// website's origin 403 before anything is looked at.
#[tokio::test]
async fn ending_a_login_needs_a_session_and_the_websites_origin() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let here = test.login_by_link("anna@example.org").await;
    let there = test.login_by_link("anna@example.org").await;
    let dead = test.login_by_link("anna@example.org").await;
    test.call(Call::post("/api/auth/logout/", json!({})).cookie(&dead))
        .await;
    let there_id = test.session_public_id(&there).await;
    let before = rows(&test, &here).await;
    let mut revocations = test.state.auth.subscribe_revocations();
    let route = "/api/auth/session_revoke/";

    let answer = test.call(Call::post(route, json!({"id": there_id}))).await;
    assert_eq!(
        (answer.status, answer.code()),
        (StatusCode::UNAUTHORIZED, "no_session".to_string())
    );
    assert!(answer.set_cookies().is_empty(), "nothing to remove");
    for cookie in [dead.as_str(), "garbage"] {
        let answer = test.call(revoke_call(cookie, &there_id)).await;
        assert_eq!(
            (answer.status, answer.code()),
            (StatusCode::UNAUTHORIZED, "no_session".to_string()),
            "{cookie}"
        );
        assert!(answer.clears_cookie(), "{cookie}");
    }
    for origin in [
        None,
        Some("https://evil.example"),
        Some("https://mm.queer-augsburg.de"),
        Some("null"),
    ] {
        let answer = test
            .call(revoke_call(&here, &there_id).origin(origin))
            .await;
        assert_eq!(answer.status, StatusCode::FORBIDDEN, "{origin:?}");
        assert_eq!(
            answer.json(),
            json!({"code": "origin_rejected", "message": "Anfrage von einer fremden Seite abgelehnt."})
        );
        assert!(answer.set_cookies().is_empty(), "{origin:?}");
    }
    // The guard comes before the session and the body.
    let answer = test
        .call(Call::post(route, json!({})).raw_body("{").origin(None))
        .await;
    assert_eq!(answer.code(), "origin_rejected");
    assert_eq!(told(&mut revocations), []);
    assert_eq!(rows(&test, &here).await, before);
    assert!(test.session(&there).await.is_some());
    test.drop().await;
}

/// The session of the request can be ended by its id too: the answer removes the cookie, as
/// a logout does, and the next request of that browser is not logged in.
#[tokio::test]
async fn ending_the_login_of_the_request_removes_its_cookie() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let here = test.login_by_link("anna@example.org").await;
    let there = test.login_by_link("anna@example.org").await;
    let here_id = test.session_public_id(&here).await;
    let here_row = test.session_id(&here).await;
    let mut revocations = test.state.auth.subscribe_revocations();

    let answer = test.call(revoke_call(&here, &here_id)).await;
    assert_eq!(answer.status, StatusCode::NO_CONTENT, "{}", answer.text());
    assert!(answer.clears_cookie());
    assert_eq!(answer.set_cookies().len(), 1);
    assert_eq!(told(&mut revocations), [Revocation::Session(here_row)]);
    for call in [
        Call::get("/api/auth/session/").cookie(&here),
        Call::get("/api/auth/sessions/").cookie(&here),
        revoke_call(&here, &test.session_public_id(&there).await),
    ] {
        let answer = test.call(call).await;
        assert_eq!(
            (answer.status, answer.code()),
            (StatusCode::UNAUTHORIZED, "no_session".to_string())
        );
    }
    assert_eq!(told(&mut revocations), []);
    let list = listed(&test, &there).await;
    assert_eq!(ids(&list), [test.session_public_id(&there).await]);
    test.drop().await;
}

/// A database that does not answer is 500 `internal` for both routes, not "logged out": the
/// cookie stays.
#[tokio::test]
async fn a_database_that_fails_is_an_internal_error_of_both_routes() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let here = test.login_by_link("anna@example.org").await;
    let here_id = test.session_public_id(&here).await;
    test.db.pool.close().await;
    for call in [
        Call::get("/api/auth/sessions/").cookie(&here),
        revoke_call(&here, &here_id),
    ] {
        let answer = test.call(call).await;
        assert_eq!(answer.status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(answer.code(), "internal");
        assert!(answer.set_cookies().is_empty(), "the cookie stays");
    }
    test.drop().await;
}
