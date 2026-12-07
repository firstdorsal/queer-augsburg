//! The live editor's WebSocket and the login: a real server on `[::1]`, a real WebSocket
//! client. A logout, "überall abmelden" from another device, or the end of one login by its
//! id closes open editors at once (4401), and the periodic check (`may_stay`) ends sockets of
//! expired or revoked sessions and of users who lost the capability, and keeps the session
//! of an open editor active.

#![forbid(unsafe_code)]

use axum::http::StatusCode;
use backend::auth::{Revocation, REVOCATION_CHANNEL_CAPACITY};
use backend::config::WebOrigin;
use backend::document_rooms::{CLOSE_NO_PERMISSION, CLOSE_SESSION};
use backend::methods::document_sync::{may_stay, SessionCheck, MAX_UNANSWERED_SESSION_CHECKS};
use futures_util::StreamExt;
use serde_json::json;
use std::net::SocketAddr;
use std::time::Duration;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::Message;

mod auth_support;
mod db_support;
mod drop_guard;
use auth_support::passkeys::{authenticator, next_peer, register};
use auth_support::second_factor::{
    authenticator_app_row, passkey_step, session_without_second_factor, verify_call, Factor,
};
use auth_support::{eventually, revoke_call, AuthTest, Call, COOKIE, UI_ORIGIN};

/// How fast a pushed logout must reach the socket.
const PUSHED: Duration = Duration::from_secs(2);

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// The router served on a port of its own, as `main` serves it.
async fn serve(test: &AuthTest) -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("[::1]:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = test.router();
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap()
    });
    address
}

async fn open(
    address: SocketAddr,
    document: &str,
    cookie: Option<&str>,
) -> Result<Socket, StatusCode> {
    open_from(address, document, cookie, Some(UI_ORIGIN)).await
}

/// [`open`] from a page of `origin` (`None`: no `Origin` header).
async fn open_from(
    address: SocketAddr,
    document: &str,
    cookie: Option<&str>,
    origin: Option<&str>,
) -> Result<Socket, StatusCode> {
    let mut request = format!("ws://{address}/api/document_sync/{document}")
        .into_client_request()
        .unwrap();
    if let Some(origin) = origin {
        request
            .headers_mut()
            .insert("origin", origin.parse().unwrap());
    }
    if let Some(cookie) = cookie {
        request
            .headers_mut()
            .insert("cookie", format!("{COOKIE}={cookie}").parse().unwrap());
    }
    match tokio_tungstenite::connect_async(request).await {
        Ok((socket, _)) => Ok(socket),
        Err(tokio_tungstenite::tungstenite::Error::Http(response)) => Err(response.status()),
        Err(e) => panic!("{e}"),
    }
}

/// Reads until the server closes; returns the close code, `None` if `within` passed first.
async fn closed_with(socket: &mut Socket, within: Duration) -> Option<u16> {
    tokio::time::timeout(within, async {
        while let Some(message) = socket.next().await {
            match message {
                Ok(Message::Close(Some(frame))) => return u16::from(frame.code),
                Ok(Message::Close(None)) => return u16::from(CloseCode::Status),
                Ok(_) => {}
                Err(e) => panic!("{e}"),
            }
        }
        panic!("ended without a close frame")
    })
    .await
    .ok()
}

async fn editor(test: &AuthTest, email: &str) -> String {
    let cookie = test.login_by_link(email).await;
    test.execute(&format!(
        "UPDATE users SET capabilities = '{{UpdateDocuments}}' WHERE email = '{email}'"
    ))
    .await;
    cookie
}

#[tokio::test]
async fn a_logout_closes_the_editor_at_once() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let address = serve(&test).await;
    let document = test
        .db
        .create_document("# Protokoll", vec![], "x")
        .await
        .unwrap()
        ._id;
    let here = editor(&test, "anna@example.org").await;
    let other = editor(&test, "bob@example.org").await;

    assert_eq!(
        open(address, &document, None).await.err(),
        Some(StatusCode::UNAUTHORIZED)
    );
    assert_eq!(
        open(address, &document, Some("garbage")).await.err(),
        Some(StatusCode::UNAUTHORIZED)
    );

    let mut annas = open(address, &document, Some(&here)).await.unwrap();
    let mut bobs = open(address, &document, Some(&other)).await.unwrap();
    // Both are in the room and stay there.
    assert_eq!(
        closed_with(&mut annas, Duration::from_millis(300)).await,
        None
    );
    let answer = test
        .call(Call::post("/api/auth/logout/", json!({})).cookie(&here))
        .await;
    assert_eq!(answer.status, StatusCode::NO_CONTENT);
    assert_eq!(closed_with(&mut annas, PUSHED).await, Some(CLOSE_SESSION));
    // Someone else's logout is not Bob's.
    assert_eq!(
        closed_with(&mut bobs, Duration::from_millis(300)).await,
        None
    );
    // The ended session cannot open a new one.
    assert_eq!(
        open(address, &document, Some(&here)).await.err(),
        Some(StatusCode::UNAUTHORIZED)
    );
    test.call(Call::post("/api/auth/logout/", json!({})).cookie(&other))
        .await;
    assert_eq!(closed_with(&mut bobs, PUSHED).await, Some(CLOSE_SESSION));
    test.drop().await;
}

#[tokio::test]
async fn logging_out_everywhere_from_another_device_closes_every_editor() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let address = serve(&test).await;
    let document = test
        .db
        .create_document("# Protokoll", vec![], "x")
        .await
        .unwrap()
        ._id;
    let laptop = editor(&test, "anna@example.org").await;
    let tablet = editor(&test, "anna@example.org").await;
    let phone = editor(&test, "anna@example.org").await;
    let bob = editor(&test, "bob@example.org").await;
    let mut on_laptop = open(address, &document, Some(&laptop)).await.unwrap();
    let mut on_tablet = open(address, &document, Some(&tablet)).await.unwrap();
    let mut bobs = open(address, &document, Some(&bob)).await.unwrap();
    let answer = test
        .call(Call::post("/api/auth/logout_all/", json!({})).cookie(&phone))
        .await;
    assert_eq!(answer.status, StatusCode::NO_CONTENT);
    assert_eq!(
        closed_with(&mut on_laptop, PUSHED).await,
        Some(CLOSE_SESSION)
    );
    assert_eq!(
        closed_with(&mut on_tablet, PUSHED).await,
        Some(CLOSE_SESSION)
    );
    assert_eq!(
        closed_with(&mut bobs, Duration::from_millis(300)).await,
        None
    );
    drop(bobs);
    test.drop().await;
}

/// A login in a browser that still has a session (a link opened there) ends that session, and
/// an editor open on it closes at once, not at its next periodic check.
#[tokio::test]
async fn a_new_login_in_the_same_browser_closes_the_editor_of_the_old_session() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let address = serve(&test).await;
    let document = test
        .db
        .create_document("# Protokoll", vec![], "x")
        .await
        .unwrap()
        ._id;
    let old = editor(&test, "anna@example.org").await;
    let mut socket = open(address, &document, Some(&old)).await.unwrap();
    assert_eq!(
        closed_with(&mut socket, Duration::from_millis(300)).await,
        None
    );
    let token = test.link_for("anna@example.org").await;
    let answer = test
        .call(Call::post("/api/auth/magic_link_verify/", json!({"token": token})).cookie(&old))
        .await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text());
    assert_eq!(closed_with(&mut socket, PUSHED).await, Some(CLOSE_SESSION));

    // The same for a login with a second factor: the new session registers a passkey, and
    // the next link is used in its browser with that passkey.
    let old = answer.session_cookie().unwrap();
    let mut key = authenticator();
    register(&test, &old, &mut key, "Handy").await;
    let mut socket = open(address, &document, Some(&old)).await.unwrap();
    let token = test.link_for("anna@example.org").await;
    let proof = passkey_step(&test, &token, &mut key).await;
    // A refused try leaves the editor open.
    let refused = test
        .call(verify_call(&token, None).cookie(&old).peer(&next_peer()))
        .await;
    assert_eq!(refused.code(), "second_factor_required");
    assert_eq!(
        closed_with(&mut socket, Duration::from_millis(300)).await,
        None
    );
    let answer = test
        .call(
            verify_call(&token, Some(proof))
                .cookie(&old)
                .peer(&next_peer()),
        )
        .await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text());
    assert_eq!(closed_with(&mut socket, PUSHED).await, Some(CLOSE_SESSION));
    test.drop().await;
}

/// An account's first passkey ends its other sessions, which proved no second factor: an
/// editor open on one of them closes at once, the one of the session that registered the
/// passkey stays open. A session that proved none opens no editor while the account has the
/// passkey.
#[tokio::test]
async fn the_first_passkey_closes_the_editors_of_the_accounts_other_sessions() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let address = serve(&test).await;
    let document = test
        .db
        .create_document("# Protokoll", vec![], "x")
        .await
        .unwrap()
        ._id;
    let registering = editor(&test, "anna@example.org").await;
    let elsewhere = test.login_by_link("anna@example.org").await;
    let mut stays = open(address, &document, Some(&registering)).await.unwrap();
    let mut closes = open(address, &document, Some(&elsewhere)).await.unwrap();
    register(&test, &registering, &mut authenticator(), "Handy").await;
    assert_eq!(closed_with(&mut closes, PUSHED).await, Some(CLOSE_SESSION));
    assert_eq!(
        closed_with(&mut stays, Duration::from_millis(300)).await,
        None
    );
    assert_eq!(
        open(address, &document, Some(&elsewhere)).await.err(),
        Some(StatusCode::UNAUTHORIZED)
    );
    let unproven =
        session_without_second_factor(&test, "anna@example.org", "MagicLink", None).await;
    assert_eq!(
        open(address, &document, Some(&unproven)).await.err(),
        Some(StatusCode::UNAUTHORIZED)
    );
    test.drop().await;
}

#[tokio::test]
async fn the_periodic_check_ends_expired_revoked_and_unauthorized_editors() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let cookie = editor(&test, "anna@example.org").await;
    let hash = backend::auth::tokens::parse_token(&cookie).unwrap();
    let (session, user) = test
        .db
        .session_by_token_hash(&hash, backend::auth::now_ms())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        may_stay(&test.state, session, &user).await,
        SessionCheck::Live
    );
    test.execute("UPDATE users SET capabilities = '{UpdateMeetings}'")
        .await;
    assert!(matches!(
        may_stay(&test.state, session, &user).await,
        SessionCheck::Ended(CLOSE_NO_PERMISSION, _)
    ));
    test.execute("UPDATE users SET capabilities = '{UpdateDocuments}'")
        .await;
    test.execute("UPDATE sessions SET idle_expires_at = 1")
        .await;
    assert!(matches!(
        may_stay(&test.state, session, &user).await,
        SessionCheck::Ended(CLOSE_SESSION, _)
    ));
    test.execute("UPDATE sessions SET idle_expires_at = absolute_expires_at, revoked_at = 1")
        .await;
    assert!(matches!(
        may_stay(&test.state, session, &user).await,
        SessionCheck::Ended(CLOSE_SESSION, _)
    ));
    // A database that does not answer is no answer: the socket decides how many to take
    // (`document_sync::MAX_UNANSWERED_SESSION_CHECKS`).
    test.db.pool.close().await;
    assert_eq!(
        may_stay(&test.state, session, &user).await,
        SessionCheck::Unanswered
    );
    test.drop().await;
}

/// The poll itself, not only `may_stay`. A session ended or a capability taken in the database by
/// hand pushes nothing; the open editor learns it at the next check and closes with 4401 or 4403.
#[tokio::test]
async fn an_open_editor_is_closed_by_the_periodic_check() {
    let Some(test) = AuthTest::with_context(
        |_| {},
        |auth, _| auth.editor_check_interval(Duration::from_millis(200)),
    )
    .await
    else {
        return;
    };
    let address = serve(&test).await;
    let document = test
        .db
        .create_document("# Protokoll", vec![], "x")
        .await
        .unwrap()
        ._id;
    let anna = editor(&test, "anna@example.org").await;
    let bob = editor(&test, "bob@example.org").await;
    let mut anna_socket = open(address, &document, Some(&anna)).await.unwrap();
    let mut bob_socket = open(address, &document, Some(&bob)).await.unwrap();
    // Nothing to close for while both may stay: the check runs and lets them be.
    assert_eq!(
        closed_with(&mut anna_socket, Duration::from_millis(700)).await,
        None
    );
    test.execute(&format!(
        "UPDATE sessions SET revoked_at = {} WHERE user_id = \
         (SELECT _id FROM users WHERE email = 'anna@example.org')",
        backend::auth::now_ms()
    ))
    .await;
    test.execute("UPDATE users SET capabilities = '{}' WHERE email = 'bob@example.org'")
        .await;
    assert_eq!(
        closed_with(&mut anna_socket, PUSHED).await,
        Some(CLOSE_SESSION)
    );
    assert_eq!(
        closed_with(&mut bob_socket, PUSHED).await,
        Some(CLOSE_NO_PERMISSION)
    );
    test.drop().await;
}

/// The editor's socket opens only from the origins the origin guard and CORS allow: a page
/// of a sibling host, of plain http, of another site, an opaque origin or none gets 403 before
/// the upgrade, though it sends a live editor's cookie; the website and an allowed origin get
/// the editor.
#[tokio::test]
async fn the_editor_opens_only_from_an_allowed_origin() {
    let Some(test) = AuthTest::with(|s| {
        s.allowed_origins
            .push(WebOrigin::parse("https://other.example").unwrap())
    })
    .await
    else {
        return;
    };
    let address = serve(&test).await;
    let document = test
        .db
        .create_document("# Protokoll", vec![], "x")
        .await
        .unwrap()
        ._id;
    let anna = editor(&test, "anna@example.org").await;
    for origin in [
        Some("https://mm.queer-augsburg.de"),
        Some("http://queer-augsburg.de"),
        Some("https://queer-augsburg.de.evil.example"),
        Some("https://evil.example"),
        Some("null"),
        None,
    ] {
        assert_eq!(
            open_from(address, &document, Some(&anna), origin)
                .await
                .err(),
            Some(StatusCode::FORBIDDEN),
            "{origin:?}"
        );
    }
    for origin in [UI_ORIGIN, "https://other.example"] {
        let mut socket = open_from(address, &document, Some(&anna), Some(origin))
            .await
            .unwrap();
        assert_eq!(
            closed_with(&mut socket, Duration::from_millis(300)).await,
            None,
            "{origin}"
        );
    }
    test.drop().await;
}

/// A socket that misses pushed logouts (more of them at once than the channel keeps) asks the
/// database at once instead of waiting for its periodic check, which here would come only in an
/// hour: its session, revoked in the database without a push, closes it. A few pushes it does
/// not miss leave it open.
#[tokio::test]
async fn a_socket_that_missed_logouts_asks_the_database() {
    let Some(test) = AuthTest::with_context(
        |_| {},
        |auth, _| auth.editor_check_interval(Duration::from_secs(3600)),
    )
    .await
    else {
        return;
    };
    let address = serve(&test).await;
    let document = test
        .db
        .create_document("# Protokoll", vec![], "x")
        .await
        .unwrap()
        ._id;
    let anna = editor(&test, "anna@example.org").await;
    let mut socket = open(address, &document, Some(&anna)).await.unwrap();
    assert_eq!(
        closed_with(&mut socket, Duration::from_millis(300)).await,
        None
    );
    test.execute(&format!(
        "UPDATE sessions SET revoked_at = {} WHERE user_id = \
         (SELECT _id FROM users WHERE email = 'anna@example.org')",
        backend::auth::now_ms()
    ))
    .await;
    // Somebody else's logouts, fewer than the channel keeps: nothing missed, nothing asked.
    for other in 0..10 {
        test.state.auth.revoke(Revocation::Session(-1 - other));
    }
    assert_eq!(
        closed_with(&mut socket, Duration::from_millis(500)).await,
        None
    );
    // More than it keeps, without the socket's task getting to run in between (this test's
    // runtime has one thread): the socket misses some.
    for other in 0..(REVOCATION_CHANNEL_CAPACITY as i64 * 3) {
        test.state.auth.revoke(Revocation::Session(-1000 - other));
    }
    assert_eq!(closed_with(&mut socket, PUSHED).await, Some(CLOSE_SESSION));
    test.drop().await;
}

/// A session the database cannot confirm is not kept open for good: after
/// `MAX_UNANSWERED_SESSION_CHECKS` checks in a row without an answer, the socket closes with
/// 4401, and the editor checks its session before it reconnects.
#[tokio::test]
async fn unanswered_session_checks_close_the_editor() {
    let Some(test) = AuthTest::with_context(
        |_| {},
        |auth, _| auth.editor_check_interval(Duration::from_millis(200)),
    )
    .await
    else {
        return;
    };
    let address = serve(&test).await;
    let document = test
        .db
        .create_document("# Protokoll", vec![], "x")
        .await
        .unwrap()
        ._id;
    let anna = editor(&test, "anna@example.org").await;
    let mut socket = open(address, &document, Some(&anna)).await.unwrap();
    // Answered checks let it be.
    assert_eq!(
        closed_with(&mut socket, Duration::from_millis(700)).await,
        None
    );
    test.db.pool.close().await;
    assert_eq!(MAX_UNANSWERED_SESSION_CHECKS, 3);
    assert_eq!(closed_with(&mut socket, PUSHED).await, Some(CLOSE_SESSION));
    test.drop().await;
}

/// Ending one login by its id (`POST /api/auth/session_revoke/`) closes the editors open on
/// that session at once, as its logout would, and no other: not the one of another session
/// of the same account, not another account's. An id that names none of the caller's logins
/// closes nothing, also the id of a session that is live and no login. Ending the session of
/// the request closes its own editor. These sockets check their sessions in the database only
/// every 30 seconds, so what closes one here is the push.
#[tokio::test]
async fn ending_a_login_by_its_id_closes_its_editors_and_no_others() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let address = serve(&test).await;
    let document = test
        .db
        .create_document("# Protokoll", vec![], "x")
        .await
        .unwrap()
        ._id;
    let laptop = editor(&test, "anna@example.org").await;
    let tablet = editor(&test, "anna@example.org").await;
    let phone = editor(&test, "anna@example.org").await;
    let bob = editor(&test, "bob@example.org").await;
    let mut on_laptop = open(address, &document, Some(&laptop)).await.unwrap();
    let mut on_tablet = open(address, &document, Some(&tablet)).await.unwrap();
    let mut bobs = open(address, &document, Some(&bob)).await.unwrap();
    // The revoke of `id` with the cookie: the status and, of a refusal, its code.
    let shared = &test;
    let revoked = move |cookie: &str, id: &str| {
        let call = revoke_call(cookie, id);
        async move {
            let answer = shared.call(call).await;
            let code = (!answer.status.is_success()).then(|| answer.code());
            (answer.status, code)
        }
    };
    let not_found = (StatusCode::NOT_FOUND, Some("session_not_found".to_string()));

    // Another account's id and an unknown one: nothing ends, every editor stays.
    let unknown = uuid::Uuid::new_v4().to_string();
    for id in [test.session_public_id(&bob).await, unknown] {
        assert_eq!(revoked(&phone, &id).await, not_found);
    }
    for socket in [&mut on_laptop, &mut on_tablet, &mut bobs] {
        assert_eq!(closed_with(socket, Duration::from_millis(300)).await, None);
    }

    let laptop_id = test.session_public_id(&laptop).await;
    assert_eq!(
        revoked(&phone, &laptop_id).await,
        (StatusCode::NO_CONTENT, None)
    );
    assert_eq!(
        closed_with(&mut on_laptop, PUSHED).await,
        Some(CLOSE_SESSION)
    );
    // The id of a session that has ended names no login: the other editors stay.
    assert_eq!(revoked(&phone, &laptop_id).await, not_found);
    for socket in [&mut on_tablet, &mut bobs] {
        assert_eq!(closed_with(socket, Duration::from_millis(300)).await, None);
    }
    // The ended session opens no editor, the others still do.
    assert_eq!(
        open(address, &document, Some(&laptop)).await.err(),
        Some(StatusCode::UNAUTHORIZED)
    );
    assert!(open(address, &document, Some(&tablet)).await.is_ok());

    // The account gains an Authenticator-App by SQL, which pushes nothing: the tablet's
    // session, which proved no second factor, is live and no login, and its editor is still
    // open. Its id, from a session that proves the app, names no login either.
    let secret = authenticator_app_row(&test.db, "anna@example.org", backend::auth::now_ms()).await;
    let proven = test
        .login_by_link_with("anna@example.org", Factor::Totp(&secret))
        .await;
    let tablet_id = test.session_public_id(&tablet).await;
    assert_eq!(revoked(&proven, &tablet_id).await, not_found);
    for socket in [&mut on_tablet, &mut bobs] {
        assert_eq!(closed_with(socket, Duration::from_millis(300)).await, None);
    }

    // The session of the request, ended by its own id: its editor closes.
    let mut on_proven = open(address, &document, Some(&proven)).await.unwrap();
    let proven_id = test.session_public_id(&proven).await;
    assert_eq!(
        revoked(&proven, &proven_id).await,
        (StatusCode::NO_CONTENT, None)
    );
    assert_eq!(
        closed_with(&mut on_proven, PUSHED).await,
        Some(CLOSE_SESSION)
    );
    assert_eq!(
        closed_with(&mut bobs, Duration::from_millis(300)).await,
        None
    );
    test.drop().await;
}

/// An open editor keeps its session active: its periodic check moves the session's last
/// activity on, as a request of the session would, and the list of the account's logins
/// shows that. At most once a minute: the checks after the one that wrote it leave it.
#[tokio::test]
async fn an_open_editor_moves_the_last_activity_the_list_shows() {
    let Some(test) = AuthTest::with_context(
        |_| {},
        |auth, _| auth.editor_check_interval(Duration::from_millis(200)),
    )
    .await
    else {
        return;
    };
    let address = serve(&test).await;
    let document = test
        .db
        .create_document("# Protokoll", vec![], "x")
        .await
        .unwrap()
        ._id;
    let desk = editor(&test, "anna@example.org").await;
    let elsewhere = test.login_by_link("anna@example.org").await;
    let desk_id = test.session_public_id(&desk).await;
    // What another session of the account is shown for the desk's last activity.
    let last_seen = || async {
        let answer = test
            .call(Call::get("/api/auth/sessions/").cookie(&elsewhere))
            .await;
        assert_eq!(answer.status, StatusCode::OK, "{}", answer.text());
        let list = answer.json();
        let entry = list["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["id"] == json!(desk_id))
            .expect("the desk's session is listed")
            .clone();
        entry["last_seen_at"].as_i64().unwrap()
    };
    let five_minutes_ago = backend::auth::now_ms() - 5 * 60_000;
    let set_back = format!(
        "UPDATE sessions SET last_seen_at = {five_minutes_ago} WHERE public_id = '{desk_id}'"
    );

    // Without an editor nothing moves it: the list is asked by the other session.
    test.execute(&set_back).await;
    assert_eq!(last_seen().await, five_minutes_ago);

    // Opening the editor is a request of the session, so the row is set back once more
    // behind it: what moves it from here on is the editor's check. Every check runs after
    // `started`, so whatever a check writes after the row was set back is no earlier.
    let started = backend::auth::now_ms();
    let mut socket = open(address, &document, Some(&desk)).await.unwrap();
    test.execute(&set_back).await;
    assert!(
        eventually(|| async { last_seen().await >= started }).await,
        "the open editor never moved its session on"
    );
    let moved_to = last_seen().await;
    // Further checks within the minute read the session and do not write it.
    assert_eq!(
        closed_with(&mut socket, Duration::from_millis(700)).await,
        None
    );
    assert_eq!(last_seen().await, moved_to);
    test.drop().await;
}
