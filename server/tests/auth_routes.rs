//! The login routes through the real router (`router::build`), as a browser calls them: the
//! origin guard, the mailed link, sessions and their cookie, the dev login, the routes stale
//! web bundles still call, and what the session means for the other routes.

#![forbid(unsafe_code)]

use axum::http::StatusCode;
use serde_json::json;
use std::sync::Arc;

mod auth_support;
mod db_support;
mod drop_guard;
use auth_support::{still_limited, token_in, until_limited, AuthTest, Call, COOKIE, UI_ORIGIN};
use backend::auth::client_ip::ClientKey;
use backend::auth::rate_limit::Limit;
use backend::config::WebOrigin;

#[tokio::test]
async fn posts_need_the_website_as_origin_and_gets_do_not() {
    let Some(test) = AuthTest::with(|s| {
        s.allowed_origins
            .push(WebOrigin::parse("https://other.example").unwrap())
    })
    .await
    else {
        return;
    };
    let request = || {
        Call::post(
            "/api/auth/magic_link_request/",
            json!({"email": "a@example.org", "redirect_to": null}),
        )
    };
    for origin in [
        None,
        Some("https://evil.example"),
        Some("https://mm.queer-augsburg.de"),
        Some("null"),
    ] {
        let answer = test.call(request().origin(origin)).await;
        assert_eq!(answer.status, StatusCode::FORBIDDEN, "{origin:?}");
        assert_eq!(
            answer.json(),
            json!({"code": "origin_rejected", "message": "Anfrage von einer fremden Seite abgelehnt."})
        );
    }
    assert!(test.mailer.mails().is_empty());
    for origin in [UI_ORIGIN, "https://other.example"] {
        let answer = test
            .call(
                request()
                    .origin(Some(origin))
                    .peer(&format!("[2001:db8:{}::1]:1", origin.len())),
            )
            .await;
        assert_eq!(answer.status, StatusCode::ACCEPTED, "{origin}");
    }
    // Every other POST too, before its handler: nothing is written.
    let answer = test
        .call(Call::post("/api/update_meeting/", json!({})).origin(None))
        .await;
    assert_eq!(answer.status, StatusCode::FORBIDDEN);
    let answer = test
        .call(
            Call::post("/api/create_document/", json!({"title": "x"}))
                .origin(Some("https://evil.example")),
        )
        .await;
    assert_eq!(answer.status, StatusCode::FORBIDDEN);
    // GETs pass without one: the handler answers.
    let answer = test.call(Call::get("/api/auth/session/")).await;
    assert_eq!(
        (answer.status, answer.code()),
        (StatusCode::UNAUTHORIZED, "no_session".to_string())
    );
    // The handler answers, not the guard.
    let answer = test.call(Call::get("/api/places/")).await;
    assert_eq!(
        (answer.status, answer.text().as_str()),
        (StatusCode::UNAUTHORIZED, "Unauthorized")
    );
    test.drop().await;
}

#[tokio::test]
async fn a_link_request_answers_the_same_for_every_address_and_mails_the_link() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    test.execute("INSERT INTO users (_id, email) VALUES ('known', 'known@example.org')")
        .await;
    let mut answers = Vec::new();
    for (email, peer) in [
        (" Known@Example.org ", "[2001:db8:1::1]:1"),
        ("unknown@example.org", "[2001:db8:2::1]:1"),
    ] {
        let answer = test
            .call(
                Call::post(
                    "/api/auth/magic_link_request/",
                    json!({"email": email, "redirect_to": null}),
                )
                .peer(peer),
            )
            .await;
        answers.push((answer.status, answer.body.clone(), answer.set_cookies()));
    }
    assert_eq!(answers[0], answers[1]);
    assert_eq!(answers[0].0, StatusCode::ACCEPTED);
    assert_eq!(answers[0].1, b"{}");
    let mails = test.mails(2);
    assert_eq!(mails[0].to, "known@example.org", "to the folded address");
    assert_eq!(mails[1].to, "unknown@example.org");
    for mail in &mails {
        assert_eq!(mail.subject, "Dein Anmeldelink für Queer Augsburg");
        let link = format!(
            "https://queer-augsburg.de/login/verify#token={}",
            token_in(&mail.text)
        );
        assert!(mail.text.contains(&link), "{}", mail.text);
    }
    // Within the minute from the same client (another address of its /64): the same answer,
    // no mail.
    let again = |peer: &str| {
        Call::post(
            "/api/auth/magic_link_request/",
            json!({"email": "KNOWN@example.org", "redirect_to": "/dokumente"}),
        )
        .peer(peer)
    };
    let answer = test.call(again("[2001:db8:1::2]:1")).await;
    assert_eq!(
        (answer.status, answer.body.as_slice()),
        (StatusCode::ACCEPTED, b"{}".as_slice())
    );
    assert_eq!(test.mailer.mails().len(), 2);
    // Another client is not held back by the first one's requests: whoever knows a member's address
    // cannot keep the member's own link from coming.
    let answer = test.call(again("[2001:db8:3::1]:1")).await;
    assert_eq!(answer.status, StatusCode::ACCEPTED);
    let mails = test.mails(3);
    assert_eq!(mails[2].to, "known@example.org");
    test.drop().await;
}

/// A stranger who uses up a member's address from one client (five links an hour) does not
/// stop the member's own request from another client; many clients together stop at the
/// address's cap of twenty an hour.
#[tokio::test]
async fn one_client_cannot_use_up_an_address_for_another() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let request = |peer: &str| {
        Call::post(
            "/api/auth/magic_link_request/",
            json!({"email": "vorstand@example.org", "redirect_to": null}),
        )
        .peer(peer)
    };
    for _ in 0..5 {
        assert_eq!(
            test.call(request("198.51.100.66:1")).await.status,
            StatusCode::ACCEPTED
        );
        // Out of the way of the stranger's own cooldown, not of the hour.
        test.execute("UPDATE magic_link_tokens SET created_at = created_at - 61000")
            .await;
    }
    assert_eq!(test.mails(5).len(), 5);
    assert_eq!(
        test.call(request("198.51.100.66:1")).await.status,
        StatusCode::ACCEPTED
    );
    assert_eq!(
        test.mailer.mails().len(),
        5,
        "the stranger's sixth is held back"
    );
    // The member, from their own connection.
    assert_eq!(
        test.call(request("[2001:db8:42::1]:1")).await.status,
        StatusCode::ACCEPTED
    );
    assert_eq!(test.mails(6)[5].to, "vorstand@example.org");
    // Fifteen more clients: the address's cap of twenty an hour.
    for i in 0..15 {
        let answer = test
            .call(request(&format!("[2001:db8:{:x}::1]:1", 0x100 + i)))
            .await;
        assert_eq!(answer.status, StatusCode::ACCEPTED);
    }
    assert_eq!(test.mails(20).len(), 20);
    test.call(request("[2001:db8:999::1]:1")).await;
    assert_eq!(test.mailer.mails().len(), 20);
    test.drop().await;
}

/// The server's mail budget: requests from ever new sites (each IPv6 /48 its own client and
/// site) to ever new addresses get their 202, but beyond the budget no mail. Their links are
/// kept all the same: a held-back link leaves the row a mailed one leaves. The limits stand still, so the counts are exact.
#[tokio::test]
async fn mails_stop_at_the_servers_budget_whoever_asks() {
    let Some((test, _clock)) = AuthTest::with_stopped_limits().await else {
        return;
    };
    let requests = auth_support::limits_mails_per_minute() + 10;
    for i in 0..requests {
        let answer = test
            .call(
                Call::post(
                    "/api/auth/magic_link_request/",
                    json!({"email": format!("flood{i}@example.org"), "redirect_to": null}),
                )
                .peer(&format!("[2001:db8:{:x}::1]:1", 0x1000 + i)),
            )
            .await;
        assert_eq!(answer.status, StatusCode::ACCEPTED, "{i}");
    }
    test.mails(auth_support::limits_mails_per_minute());
    assert_eq!(
        test.mailer.mails().len(),
        auth_support::limits_mails_per_minute()
    );
    assert_eq!(test.state.auth.limits().held_back(), 10);
    let links: i64 = test.scalar("SELECT count(*) FROM magic_link_tokens").await;
    assert_eq!(links as usize, requests, "held back links are kept");
    test.drop().await;
}

/// The budget is shared by everybody, so a stranger who keeps it empty with made-up addresses
/// must not hold back a member's link. A link to an account's login address is never held back
/// by it (it takes a mail while there is one, as every link does); one to an address without
/// an account is.
#[tokio::test]
async fn a_stranger_using_up_the_mail_budget_does_not_hold_back_a_members_link() {
    let Some((test, _clock)) = AuthTest::with_stopped_limits().await else {
        return;
    };
    const LINK: &str = "Dein Anmeldelink für Queer Augsburg";
    test.login_by_link("member@example.org").await;
    test.flood_mail_budget().await;
    let request = |email: &str, peer: &str| {
        Call::post(
            "/api/auth/magic_link_request/",
            json!({"email": email, "redirect_to": null}),
        )
        .peer(peer)
    };
    for spelling in ["member@example.org", " MEMBER@example.org"] {
        let answer = test.call(request(spelling, "198.51.100.20:1")).await;
        assert_eq!(answer.status, StatusCode::ACCEPTED);
        // Out of the way of the member's own cooldown.
        test.execute("UPDATE magic_link_tokens SET created_at = created_at - 61000")
            .await;
    }
    // The login's link and both of these, picked by recipient: where the flood's own mails
    // land among them does not matter.
    assert_eq!(test.mails_to("member@example.org", LINK, 3).len(), 3);
    // Made-up addresses right after still draw on the budget, which gives nothing back here.
    for i in 0..3 {
        let answer = test
            .call(request(&format!("late{i}@example.net"), "198.51.100.21:1"))
            .await;
        assert_eq!(answer.status, StatusCode::ACCEPTED);
    }
    let late_mails = test
        .mailer
        .mails()
        .iter()
        .filter(|mail| mail.to.starts_with("late"))
        .count();
    assert_eq!(late_mails, 0);
    // Their links are kept, like a mailed one.
    let links: i64 = test
        .scalar("SELECT count(*) FROM magic_link_tokens WHERE email LIKE 'late%'")
        .await;
    assert_eq!(links, 3);
    test.drop().await;
}

/// With the mail budget used up, a link for an address with an account is mailed and one for
/// an address without is held back. Both must leave the same row behind: were a held-back link
/// deleted, the next request of the same client would store a new one (insert and commit)
/// where an account's hits the cooldown (a rollback), and the time between the two answers
/// would tell which addresses have an account. Here a client asks twice for each kind of
/// address: one row each, the second request stores nothing, either way.
#[tokio::test]
async fn a_held_back_link_leaves_the_same_row_as_a_mailed_one() {
    let Some((test, _clock)) = AuthTest::with_stopped_limits().await else {
        return;
    };
    test.login_by_link("member@example.org").await;
    test.flood_mail_budget().await;
    let request = |email: &str| {
        Call::post(
            "/api/auth/magic_link_request/",
            json!({"email": email, "redirect_to": null}),
        )
        .peer("198.51.100.40:1")
    };
    // The rows of the last hour (login_by_link moved its own a day back).
    let rows = |email: &'static str| {
        let test = &test;
        async move {
            let ids: Vec<i64> = sqlx::query_scalar(
                "SELECT id FROM magic_link_tokens WHERE email = $1 \
                 AND created_at > (extract(epoch FROM now()) * 1000)::bigint - 3600000 \
                 ORDER BY id",
            )
            .bind(email)
            .fetch_all(&test.db.pool)
            .await
            .unwrap();
            ids
        }
    };
    let mut first = Vec::new();
    for email in ["member@example.org", "nobody@example.org"] {
        let answer = test.call(request(email)).await;
        assert_eq!(answer.status, StatusCode::ACCEPTED);
        first.push(rows(email).await);
    }
    for (email, first) in ["member@example.org", "nobody@example.org"]
        .into_iter()
        .zip(&first)
    {
        assert_eq!(first.len(), 1, "{email}: one row after the first request");
        let answer = test.call(request(email)).await;
        assert_eq!(answer.status, StatusCode::ACCEPTED);
        assert_eq!(
            &rows(email).await,
            first,
            "{email}: the second request stores nothing and the first row stays"
        );
    }
    // The member's link went out, the other was held back by the budget.
    let link = "Dein Anmeldelink für Queer Augsburg";
    assert_eq!(test.mails_to("member@example.org", link, 2).len(), 2);
    assert!(test
        .mailer
        .mails()
        .iter()
        .all(|mail| mail.to != "nobody@example.org"));
    test.drop().await;
}

/// The mail budget is shared, and anyone can watch it through mailboxes of their own. The
/// prober keeps it used up, waits until exactly one mail of it is back (2 s on the stopped
/// clock), asks for a link to the probed address and at once for one to a fresh address of
/// their own, and looks whether that one arrives. Were a link to an account to leave the
/// budget untouched, it would arrive exactly for the addresses with an account. The probed
/// address takes the mail either way, so the prober's own link is held back for both.
#[tokio::test]
async fn the_mail_budget_does_not_tell_which_addresses_have_an_account() {
    let Some((test, clock)) = AuthTest::with_stopped_limits().await else {
        return;
    };
    const LINK: &str = "Dein Anmeldelink für Queer Augsburg";
    test.login_by_link("member@example.org").await;
    test.flood_mail_budget().await;
    let limits = test.state.auth.limits();
    let request = |email: &str| {
        Call::post(
            "/api/auth/magic_link_request/",
            json!({"email": email, "redirect_to": null}),
        )
        .peer("203.0.113.9:1")
    };
    let mut verdicts = Vec::new();
    for (round, probed) in ["member@example.org", "nobody@example.org"]
        .into_iter()
        .enumerate()
    {
        clock.advance(std::time::Duration::from_secs(2));
        assert_eq!(
            test.call(request(probed)).await.status,
            StatusCode::ACCEPTED
        );
        let canary = format!("prober+{round}@example.com");
        let held_back = limits.held_back();
        assert_eq!(
            test.call(request(&canary)).await.status,
            StatusCode::ACCEPTED
        );
        let arrived = limits.held_back() == held_back;
        // What the prober's mailbox shows agrees with the budget's count.
        if arrived {
            test.mails_to(&canary, LINK, 1);
        } else {
            assert!(test.mailer.mails().iter().all(|mail| mail.to != canary));
        }
        verdicts.push((probed, arrived));
    }
    assert_eq!(
        verdicts,
        [("member@example.org", false), ("nobody@example.org", false)]
    );
    // Each probed address took the one mail that was back: both links went out (the
    // member's would have gone out without it too).
    assert_eq!(test.mails_to("member@example.org", LINK, 2).len(), 2);
    assert_eq!(test.mails_to("nobody@example.org", LINK, 1).len(), 1);
    test.drop().await;
}

/// One IPv6 /48 is one requester, however many /64s it uses. Twenty requests for a member's address
/// from twenty /64s of one site (each out of the cooldown) get that site's five links of the hour,
/// and the member, from another site, still gets theirs.
#[tokio::test]
async fn one_site_cannot_fill_an_addresses_hourly_cap() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let request = |peer: &str| {
        Call::post(
            "/api/auth/magic_link_request/",
            json!({"email": "vorstand@example.org", "redirect_to": null}),
        )
        .peer(peer)
    };
    for i in 0..20 {
        let answer = test
            .call(request(&format!("[2001:db8:66:{:x}::1]:1", i + 1)))
            .await;
        assert_eq!(answer.status, StatusCode::ACCEPTED, "{i}");
        test.execute("UPDATE magic_link_tokens SET created_at = created_at - 61000")
            .await;
    }
    assert_eq!(test.mailer.mails().len(), 5, "the site's five of the hour");
    let answer = test.call(request("[2001:db8:77::1]:1")).await;
    assert_eq!(answer.status, StatusCode::ACCEPTED);
    assert_eq!(test.mails(6)[5].to, "vorstand@example.org");
    test.drop().await;
}

#[tokio::test]
async fn bad_addresses_and_redirects_are_refused() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    for (body, code) in [
        (
            json!({"email": "no address", "redirect_to": null}),
            "invalid_email",
        ),
        (json!({"email": "", "redirect_to": null}), "invalid_email"),
        (
            json!({"email": "a@example.org", "redirect_to": "https://evil.example/"}),
            "invalid_redirect",
        ),
        (
            json!({"email": "a@example.org", "redirect_to": "//evil.example"}),
            "invalid_redirect",
        ),
        (
            json!({"email": "a@example.org", "redirect_to": "/login"}),
            "invalid_redirect",
        ),
    ] {
        let answer = test
            .call(Call::post("/api/auth/magic_link_request/", body.clone()))
            .await;
        assert_eq!(
            (answer.status, answer.code()),
            (StatusCode::BAD_REQUEST, code.to_string()),
            "{body}"
        );
    }
    // A body that is not the route's: the login's own error body, not a text.
    for answer in [
        test.call(Call::post(
            "/api/auth/magic_link_request/",
            json!({"email": 1, "redirect_to": null}),
        ))
        .await,
        test.call(Call::post("/api/auth/magic_link_request/", json!({})).raw_body("{"))
            .await,
    ] {
        assert_eq!(
            (answer.status, answer.code()),
            (StatusCode::BAD_REQUEST, "invalid_request".to_string())
        );
    }
    assert!(test.mailer.mails().is_empty());
    // A missing `redirect_to` is `null`.
    let answer = test
        .call(Call::post(
            "/api/auth/magic_link_request/",
            json!({"email": "a@example.org"}),
        ))
        .await;
    assert_eq!(answer.status, StatusCode::ACCEPTED);
    let token = test.link_token(1);
    let answer = test
        .call(Call::post(
            "/api/auth/magic_link_verify/",
            json!({"token": token}),
        ))
        .await;
    assert_eq!(answer.json()["redirect_to"], "/ich");
    test.drop().await;
}

#[tokio::test]
async fn a_link_logs_in_once_creates_the_account_and_returns_where_it_was_for() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let answer = test
        .call(Call::post(
            "/api/auth/magic_link_request/",
            json!({"email": "Neu@Example.org", "redirect_to": "/dokumente/abc?x=1"}),
        ))
        .await;
    assert_eq!(answer.status, StatusCode::ACCEPTED);
    let token = test.link_token(1);
    let inspect = || Call::post("/api/auth/magic_link_inspect/", json!({"token": token}));
    for _ in 0..2 {
        let answer = test.call(inspect()).await;
        assert_eq!(
            answer.json(),
            json!({"email": "neu@example.org", "account_exists": false})
        );
    }
    let answer = test
        .call(Call::post(
            "/api/auth/magic_link_verify/",
            json!({"token": token}),
        ))
        .await;
    assert_eq!(answer.status, StatusCode::OK);
    assert_eq!(
        answer.json(),
        json!({"redirect_to": "/dokumente/abc?x=1", "created": true})
    );
    let cookie = answer.set_cookies().pop().unwrap();
    let value = answer.session_cookie().unwrap();
    assert_eq!(value.len(), 43);
    for attribute in [
        "HttpOnly",
        "Secure",
        "SameSite=Lax",
        "Path=/",
        "Max-Age=7776000",
    ] {
        assert!(cookie.split("; ").any(|a| a == attribute), "{cookie}");
    }
    assert!(!cookie.contains("Domain"));
    // The cookie is a session of the new account.
    let session = test
        .call(Call::get("/api/auth/session/").cookie(&value))
        .await;
    let body = session.json();
    assert_eq!(body["email"], "neu@example.org");
    assert_eq!(body["method"], "MagicLink");
    let user_id = body["user_id"].as_str().unwrap().to_string();
    let own = test
        .call(Call::get("/api/get_own_user/").cookie(&value))
        .await;
    assert_eq!(
        own.json(),
        json!({"_id": user_id, "member": null, "capabilities": []})
    );
    // Used: the same codes for looking and using.
    for call in [
        inspect(),
        Call::post("/api/auth/magic_link_verify/", json!({"token": token})),
    ] {
        let answer = test.call(call).await;
        assert_eq!(
            (answer.status, answer.code()),
            (StatusCode::GONE, "link_used".to_string())
        );
    }
    // Expired and unknown.
    test.execute("UPDATE magic_link_tokens SET consumed_at = NULL, expires_at = 0")
        .await;
    let answer = test.call(inspect()).await;
    assert_eq!(answer.code(), "link_expired");
    for token in ["x".repeat(43), "kurz".to_string(), auth_token_of_nothing()] {
        let answer = test
            .call(Call::post(
                "/api/auth/magic_link_verify/",
                json!({"token": token}),
            ))
            .await;
        assert_eq!(
            (answer.status, answer.code()),
            (StatusCode::GONE, "link_invalid".to_string())
        );
    }
    test.drop().await;
}

fn auth_token_of_nothing() -> String {
    backend::auth::tokens::new_token().value
}

#[tokio::test]
async fn a_link_used_in_a_logged_in_browser_ends_the_old_session() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let old = test.login_by_link("alt@example.org").await;
    test.call(Call::post(
        "/api/auth/magic_link_request/",
        json!({"email": "neu@example.org", "redirect_to": null}),
    ))
    .await;
    let token = test.link_token(2);
    let answer = test
        .call(Call::post("/api/auth/magic_link_verify/", json!({"token": token})).cookie(&old))
        .await;
    assert_eq!(answer.status, StatusCode::OK);
    let new = answer.session_cookie().unwrap();
    assert_ne!(new, old);
    let answer = test
        .call(Call::get("/api/auth/session/").cookie(&old))
        .await;
    assert_eq!(
        (answer.status, answer.code()),
        (StatusCode::UNAUTHORIZED, "no_session".to_string())
    );
    assert!(answer.clears_cookie());
    let answer = test
        .call(Call::get("/api/auth/session/").cookie(&new))
        .await;
    assert_eq!(answer.json()["email"], "neu@example.org");
    test.drop().await;
}

/// Capabilities come from the database (the admin page, SQL), never from a login.
#[tokio::test]
async fn capabilities_are_the_databases_not_the_logins() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let cookie = test.login_by_link("Vorstand@Example.org").await;
    let own = test
        .call(Call::get("/api/get_own_user/").cookie(&cookie))
        .await;
    assert_eq!(own.json()["capabilities"], json!([]));
    test.grant_every_capability("vorstand@example.org").await;
    let cookie = test.login_by_link("Vorstand@Example.org").await;
    let own = test
        .call(Call::get("/api/get_own_user/").cookie(&cookie))
        .await;
    assert_eq!(
        own.json()["capabilities"],
        json!([
            "UpdateMeetings",
            "GetUsers",
            "UpdateMemberStatus",
            "CreateMember",
            "SendMassEmail",
            "UpdateDocuments"
        ])
    );
    let cookie = test.login_by_link("mitglied@example.org").await;
    let own = test
        .call(Call::get("/api/get_own_user/").cookie(&cookie))
        .await;
    assert_eq!(own.json()["capabilities"], json!([]));
    test.drop().await;
}

#[tokio::test]
async fn link_routes_are_limited_per_client_with_retry_after() {
    let Some(test) =
        AuthTest::with(|s| s.trusted_proxies = vec!["192.168.160.27/32".parse().unwrap()]).await
    else {
        return;
    };
    let request = |i: usize| {
        Call::post(
            "/api/auth/magic_link_request/",
            json!({"email": format!("r{i}@example.org"), "redirect_to": null}),
        )
    };
    let passed = until_limited(&test, 10, |i| request(i).peer("[2001:db8:5:5::1]:1")).await;
    assert_eq!(test.mails(passed).len(), passed);
    // Another address of the same /64 is the same client, another /64 is not.
    still_limited(&test, || request(100).peer("[2001:db8:5:5::2]:1")).await;
    let answer = test.call(request(101).peer("[2001:db8:5:6::1]:1")).await;
    assert_eq!(answer.status, StatusCode::ACCEPTED);
    // Behind the trusted proxy the forwarded client counts, not the proxy, and a client
    // cannot escape by writing its own X-Forwarded-For.
    until_limited(&test, 10, |i| {
        request(200 + i)
            .peer("192.168.160.27:1")
            .header("x-forwarded-for", &format!("10.{i}.0.1, 198.51.100.9"))
    })
    .await;
    still_limited(&test, || {
        request(300)
            .peer("[::ffff:192.168.160.27]:1")
            .header("x-forwarded-for", "198.51.100.9")
    })
    .await;
    let answer = test
        .call(
            request(301)
                .peer("192.168.160.27:1")
                .header("x-forwarded-for", "198.51.100.10"),
        )
        .await;
    assert_eq!(answer.status, StatusCode::ACCEPTED);
    // Inspect and verify share their own, larger allowance.
    until_limited(&test, 30, |i| {
        let path = if i % 2 == 0 {
            "/api/auth/magic_link_inspect/"
        } else {
            "/api/auth/magic_link_verify/"
        };
        Call::post(path, json!({"token": "x"})).peer("[2001:db8:7::1]:1")
    })
    .await;
    test.drop().await;
}

#[tokio::test]
async fn the_session_cookie_decides_who_a_request_is_from() {
    let Some(test) = AuthTest::with(|s| s.legacy_routes = true).await else {
        return;
    };
    let live = test.login_by_link("live@example.org").await;
    let revoked = test.login_by_link("revoked@example.org").await;
    let expired = test.login_by_link("expired@example.org").await;
    test.call(Call::post("/api/auth/logout/", json!({})).cookie(&revoked))
        .await;
    test.execute("UPDATE sessions s SET idle_expires_at = 1, absolute_expires_at = 2 FROM users u WHERE u._id = s.user_id AND u.email = 'expired@example.org'").await;
    let own = |cookie: Option<&str>| {
        let call = Call::get("/api/get_own_user/");
        match cookie {
            Some(cookie) => call.cookie(cookie),
            None => call,
        }
    };
    for cookie in [
        None,
        Some("garbage"),
        Some(&"A".repeat(43)),
        Some(revoked.as_str()),
        Some(expired.as_str()),
    ] {
        let answer = test.call(own(cookie)).await;
        assert_eq!(
            (answer.status, answer.text().as_str()),
            (StatusCode::UNAUTHORIZED, "Unauthorized"),
            "{cookie:?}"
        );
    }
    let answer = test.call(own(Some(&live))).await;
    assert_eq!(answer.status, StatusCode::OK);
    // A plain `qa_session` is what a sibling host (`mm.`, `accounts.` …) can set for the whole
    // domain (cookie tossing): over HTTPS it is never the session, wherever it stands, even
    // when it carries a live token of another account.
    let tossed = test.login_by_link("attacker@example.org").await;
    let session_of = |cookies: String| Call::get("/api/auth/session/").header("cookie", &cookies);
    let answer = test.call(session_of(format!("qa_session={tossed}"))).await;
    assert_eq!(answer.code(), "no_session");
    assert!(answer.set_cookies().is_empty(), "nothing of ours to remove");
    for cookies in [
        format!("qa_session={tossed}; {COOKIE}={live}"),
        format!("{COOKIE}={live}; qa_session={tossed}"),
    ] {
        let answer = test.call(session_of(cookies.clone())).await;
        assert_eq!(answer.json()["email"], "live@example.org", "{cookies}");
    }
    // Names a sibling host can set for the whole domain that a percent-decoding cookie parser
    // reads as `__Host-qa_session` (the browser checks the prefix on the raw name), and a UTF-8
    // cookie that makes a strict parser drop the whole header.
    for lookalike in [
        "%5F_Host-qa_session",
        "%5F%5FHost-qa_session",
        "__Host-qa%5Fsession",
    ] {
        let answer = test.call(session_of(format!("{lookalike}={tossed}"))).await;
        assert_eq!(answer.code(), "no_session", "{lookalike}");
        assert!(answer.set_cookies().is_empty(), "{lookalike}");
        for cookies in [
            format!("{lookalike}={tossed}; {COOKIE}={live}"),
            format!("{COOKIE}={live}; {lookalike}={tossed}"),
        ] {
            let answer = test.call(session_of(cookies.clone())).await;
            assert_eq!(answer.json()["email"], "live@example.org", "{cookies}");
        }
    }
    let answer = test
        .call(session_of(format!("tossed=Grüße; {COOKIE}={live}")))
        .await;
    assert_eq!(answer.json()["email"], "live@example.org");
    // The legacy routes say the same.
    for path in ["/api/get_session_cookie/", "/api/create_own_user/"] {
        let answer = test.call(Call::post(path, json!({})).cookie(&live)).await;
        assert_eq!(
            (answer.status, answer.text().as_str()),
            (StatusCode::OK, "OK"),
            "{path}"
        );
        for cookie in [revoked.as_str(), "garbage"] {
            let answer = test
                .call(
                    Call::post(path, json!({}))
                        .cookie(cookie)
                        .header("interosseauserassertion", "eyJ.x.y"),
                )
                .await;
            assert_eq!(
                (answer.status, answer.text().as_str()),
                (StatusCode::UNAUTHORIZED, "Unauthorized"),
                "{path}"
            );
        }
    }
    let answer = test
        .call(Call::get("/api/get_assertion_validity_seconds/"))
        .await;
    assert_eq!(answer.headers["content-type"], "text/plain; charset=utf-8");
    assert_eq!(answer.text(), "600");
    // A database that does not answer is a 500, not "logged out".
    test.db.pool.close().await;
    let answer = test.call(own(Some(&live))).await;
    assert_eq!(
        (answer.status, answer.text().as_str()),
        (StatusCode::INTERNAL_SERVER_ERROR, "Datenbankfehler")
    );
    // Without a cookie nothing is looked up.
    let answer = test.call(own(Some("garbage"))).await;
    assert_eq!(answer.status, StatusCode::UNAUTHORIZED);
    test.drop().await;
}

#[tokio::test]
async fn session_logout_and_logout_all() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let here = test.login_by_link("me@example.org").await;
    let there = test.login_by_link("me@example.org").await;
    let other = test.login_by_link("other@example.org").await;
    let answer = test
        .call(Call::get("/api/auth/session/").cookie(&here))
        .await;
    let body = answer.json();
    assert_eq!(body["email"], "me@example.org");
    assert_eq!(body["method"], "MagicLink");
    let created = body["created_at"].as_i64().unwrap();
    let expires = body["expires_at"].as_i64().unwrap();
    assert_eq!(expires - created, backend::auth::SESSION_IDLE_MS);
    let answer = test.call(Call::get("/api/auth/session/")).await;
    assert_eq!(
        (answer.status, answer.code()),
        (StatusCode::UNAUTHORIZED, "no_session".to_string())
    );
    assert!(!answer.clears_cookie(), "nothing to remove");

    let answer = test
        .call(Call::post("/api/auth/logout/", json!({})).cookie(&here))
        .await;
    assert_eq!(answer.status, StatusCode::NO_CONTENT);
    assert!(answer.clears_cookie());
    let answer = test
        .call(Call::get("/api/auth/session/").cookie(&here))
        .await;
    assert_eq!(answer.status, StatusCode::UNAUTHORIZED);
    assert!(answer.clears_cookie());
    // Again, and without any cookie: still 204.
    for call in [
        Call::post("/api/auth/logout/", json!({})).cookie(&here),
        Call::post("/api/auth/logout/", json!({})),
    ] {
        let answer = test.call(call).await;
        assert_eq!(answer.status, StatusCode::NO_CONTENT);
        assert!(answer.clears_cookie());
    }
    assert_eq!(
        test.call(Call::get("/api/auth/session/").cookie(&there))
            .await
            .status,
        StatusCode::OK
    );

    let answer = test
        .call(Call::post("/api/auth/logout_all/", json!({})))
        .await;
    assert_eq!(
        (answer.status, answer.code()),
        (StatusCode::UNAUTHORIZED, "no_session".to_string())
    );
    let fresh = test.login_by_link("me@example.org").await;
    let answer = test
        .call(Call::post("/api/auth/logout_all/", json!({})).cookie(&fresh))
        .await;
    assert_eq!(answer.status, StatusCode::NO_CONTENT);
    assert!(answer.clears_cookie());
    for cookie in [&fresh, &there] {
        assert_eq!(
            test.call(Call::get("/api/auth/session/").cookie(cookie))
                .await
                .status,
            StatusCode::UNAUTHORIZED
        );
    }
    assert_eq!(
        test.call(Call::get("/api/auth/session/").cookie(&other))
            .await
            .status,
        StatusCode::OK
    );
    test.drop().await;
}

#[tokio::test]
async fn the_dev_login_exists_only_on_a_dev_server() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let answer = test
        .call(Call::post(
            "/api/auth/dev_login/",
            json!({"email": "dev@example.org"}),
        ))
        .await;
    // No such route of the login: answered like any request a stale page makes.
    assert_eq!(
        (answer.status, answer.code()),
        (StatusCode::BAD_REQUEST, "invalid_request".to_string())
    );
    assert_eq!(test.scalar::<i64>("SELECT count(*) FROM users").await, 0);
    test.drop().await;

    let Some(test) = AuthTest::with(|s| s.dev_enabled = true).await else {
        return;
    };
    let answer = test
        .call(Call::post("/api/auth/dev_login/", json!({"email": "x"})))
        .await;
    assert_eq!(answer.code(), "invalid_email");
    let answer = test
        .call(Call::post(
            "/api/auth/dev_login/",
            json!({"email": "Dev@example.org"}),
        ))
        .await;
    assert_eq!(
        (answer.status, answer.text().as_str()),
        (StatusCode::OK, "{}")
    );
    let cookie = answer.session_cookie().unwrap();
    let session = test
        .call(Call::get("/api/auth/session/").cookie(&cookie))
        .await
        .json();
    assert_eq!(session["method"], "Dev");
    assert_eq!(session["email"], "dev@example.org");
    let own = test
        .call(Call::get("/api/get_own_user/").cookie(&cookie))
        .await
        .json();
    assert_eq!(own["capabilities"], json!([]));
    assert!(test.mailer.mails().is_empty());
    test.drop().await;
}

#[tokio::test]
async fn a_member_created_by_the_board_can_log_in_with_the_contact_address() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let board = test.login_by_link("board@example.org").await;
    test.grant_every_capability("board@example.org").await;
    let member = |email: &str| {
        json!({
            "type": "Active", "natural_person": true,
            "name": {"passport": "Alex Beispiel", "first_name": "Alex", "last_name": "Beispiel"},
            "institution": null, "pronouns": null,
            "address": {"street": "S", "number": "1", "addition": null, "zip": "86150",
                        "city": "Augsburg", "country": "DE"},
            "email": email, "phone": null, "user_notes": null,
            "approved_charter": true, "approved_privacy": true, "above_18": true
        })
    };
    // The answer says what became of the login email; the account is as old as the entry.
    let mut created = Vec::new();
    for (email, login_email) in [("Alex@Example.org", "Set"), ("BOARD@example.org", "Taken")] {
        let before = backend::auth::now_ms();
        let answer = test
            .call(Call::post("/api/admin_create_member/", member(email)).cookie(&board))
            .await;
        assert_eq!(answer.status, StatusCode::CREATED, "{}", answer.text());
        let body = answer.json();
        assert_eq!(body["login_email"], login_email, "{email}");
        let user_id = body["user_id"].as_str().unwrap();
        let stored: String = test
            .scalar(&format!(
                "SELECT email FROM members WHERE user_id = '{user_id}'"
            ))
            .await;
        assert_eq!(stored, email);
        let created_at: Option<i64> = test
            .scalar(&format!(
                "SELECT created_at FROM users WHERE _id = '{user_id}'"
            ))
            .await;
        let created_at = created_at.expect("a board-created account has its creation time");
        assert!(
            (before..=backend::auth::now_ms()).contains(&created_at),
            "{created_at}"
        );
        created.push(created_at);
    }

    let rows: Vec<(Option<String>, Option<i64>, String)> = sqlx::query_as(
        "SELECT u.email, u.email_verified_at, m.email FROM users u JOIN members m ON m.user_id = u._id ORDER BY m.email",
    )
    .fetch_all(&test.db.pool)
    .await
    .unwrap();
    assert_eq!(
        rows,
        [
            (
                Some("alex@example.org".to_string()),
                None,
                "Alex@Example.org".to_string()
            ),
            (None, None, "BOARD@example.org".to_string()),
        ]
    );
    // A database error answers 500 and leaves nothing behind: no user without its member.
    let users: i64 = test.scalar("SELECT count(*) FROM users").await;
    test.execute(
        "CREATE FUNCTION refuse() RETURNS trigger LANGUAGE plpgsql AS \
         $$ BEGIN RAISE EXCEPTION 'refused'; END $$",
    )
    .await;
    test.execute(
        "CREATE TRIGGER refuse BEFORE INSERT ON members FOR EACH ROW EXECUTE FUNCTION refuse()",
    )
    .await;
    let answer = test
        .call(Call::post("/api/admin_create_member/", member("late@example.org")).cookie(&board))
        .await;
    assert_eq!(
        answer.status,
        StatusCode::INTERNAL_SERVER_ERROR,
        "{}",
        answer.text()
    );
    assert_eq!(
        test.scalar::<i64>("SELECT count(*) FROM users").await,
        users
    );
    test.execute("DROP TRIGGER refuse ON members").await;
    // The address's first link logs into that member's account and verifies it.
    let cookie = test.login_by_link("alex@example.org").await;
    let own = test
        .call(Call::get("/api/get_own_user/").cookie(&cookie))
        .await
        .json();
    assert_eq!(own["member"]["name"]["first_name"], "Alex");
    let (verified, created_at): (Option<i64>, Option<i64>) = sqlx::query_as(
        "SELECT email_verified_at, created_at FROM users WHERE email = 'alex@example.org'",
    )
    .fetch_one(&test.db.pool)
    .await
    .unwrap();
    assert!(verified.is_some());
    assert_eq!(created_at, Some(created[0]), "the login leaves it");
    test.drop().await;
}

/// Two members the board entered with one shared contact address (import rule 4 leaves both without
/// login email): a link to it says so before and at the click, makes no account, and works once the
/// board has set the address.
#[tokio::test]
async fn a_link_to_a_member_without_login_email_asks_for_the_board() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let board = test.login_by_link("board@example.org").await;
    test.grant_every_capability("board@example.org").await;
    let member = json!({
        "type": "Active", "natural_person": true,
        "name": {"passport": "Alex Beispiel", "first_name": "Alex", "last_name": "Beispiel"},
        "institution": null, "pronouns": null,
        "address": {"street": "S", "number": "1", "addition": null, "zip": "86150",
                    "city": "Augsburg", "country": "DE"},
        "email": "Paar@Example.org", "phone": null, "user_notes": null,
        "approved_charter": true, "approved_privacy": true, "above_18": true
    });
    for _ in 0..2 {
        let answer = test
            .call(Call::post("/api/admin_create_member/", member.clone()).cookie(&board))
            .await;
        assert_eq!(answer.status, StatusCode::CREATED, "{}", answer.text());
    }
    // As the import leaves a shared address: on nobody.
    test.execute(
        "UPDATE users SET email = NULL, email_verified_at = NULL WHERE email = 'paar@example.org'",
    )
    .await;
    let users: i64 = test.scalar("SELECT count(*) FROM users").await;
    let answer = test
        .call(Call::post(
            "/api/auth/magic_link_request/",
            json!({"email": "paar@example.org", "redirect_to": null}),
        ))
        .await;
    assert_eq!(answer.status, StatusCode::ACCEPTED);
    let token = test.link_token(2);
    for path in [
        "/api/auth/magic_link_inspect/",
        "/api/auth/magic_link_verify/",
    ] {
        let answer = test
            .call(Call::post(path, json!({"token": token})).cookie(&board))
            .await;
        assert_eq!(
            (answer.status, answer.code()),
            (StatusCode::CONFLICT, "account_needs_board".to_string()),
            "{path}"
        );
        assert_eq!(
            answer.json()["message"],
            "Für diese Adresse gibt es ein Mitgliedskonto ohne Anmeldeadresse. Bitte wende dich an \
             den Vorstand."
        );
        assert!(answer.session_cookie().is_none());
    }
    assert_eq!(
        test.scalar::<i64>("SELECT count(*) FROM users").await,
        users
    );
    // The board's own session was not ended by the refused verify.
    let answer = test
        .call(Call::get("/api/auth/session/").cookie(&board))
        .await;
    assert_eq!(answer.status, StatusCode::OK);
    // The board sets the address on one of them; the same link now logs in there.
    test.execute(
        "UPDATE users SET email = 'paar@example.org' WHERE _id = \
         (SELECT min(user_id) FROM members WHERE email = 'Paar@Example.org')",
    )
    .await;
    let answer = test
        .call(Call::post(
            "/api/auth/magic_link_verify/",
            json!({"token": token}),
        ))
        .await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text());
    assert_eq!(answer.json()["created"], false);
    test.drop().await;
}

/// The server-wide cap on passkey login starts is wired into the route. The cap's numbers are
/// `auth::rate_limit`'s tests (with a fake clock). Here the server's own limiter is used up
/// directly (3000 real starts would each write a ceremony row), and then a start from a client
/// that never asked, from a site of its own, gets 429 with `Retry-After`; before, the same
/// start passes. The limits stand still: on the real clock the cap gives a start back every
/// 20 ms, which a loaded runner could spend between the drain and the call.
#[tokio::test]
async fn the_server_caps_passkey_login_starts() {
    let login_ceremonies_per_minute = auth_support::limits().login_ceremonies_per_minute.get();
    let Some((test, _clock)) = AuthTest::with_stopped_limits().await else {
        return;
    };
    let start = |site: u32| {
        Call::post("/api/auth/passkey_login_start/", json!({"email": null}))
            .peer(&format!("[2001:db8:{site:x}::1]:1"))
    };
    let answer = test.call(start(0x8000)).await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text());
    let limits = test.state.auth.limits();
    let mut taken = 0;
    while limits.check_login_start(nth_client(taken)).is_ok() {
        taken += 1;
        assert!(taken <= 2 * login_ceremonies_per_minute, "never limited");
    }
    assert_eq!(
        taken,
        login_ceremonies_per_minute - 1,
        "the first start took one"
    );
    let limited = test.call(start(0x8001)).await;
    assert_eq!(
        limited.status,
        StatusCode::TOO_MANY_REQUESTS,
        "{}",
        limited.text()
    );
    assert_eq!(limited.code(), "rate_limited");
    let wait: u64 = limited.headers["retry-after"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!(wait >= 1);
    // An email-first start is the same server-wide start.
    let limited = test
        .call(
            Call::post(
                "/api/auth/passkey_login_start/",
                json!({"email": "anna@example.org"}),
            )
            .peer("[2001:db8:8002::1]:1"),
        )
        .await;
    assert_eq!(limited.status, StatusCode::TOO_MANY_REQUESTS);
    test.drop().await;
}

/// Saved member data is confirmed by a mail to the account's login email, never to the
/// contact address in the request, and at most `memberMailsPerHour` per account and per client:
/// past that the data is still saved, without a mail.
#[tokio::test]
async fn member_data_mails_go_to_the_login_email_and_are_limited() {
    let per_hour = auth_support::limits().member_mails_per_hour.get() as usize;
    let Some((test, _clock)) = AuthTest::with_stopped_limits().await else {
        return;
    };
    let anna = test.login_by_link("anna@example.org").await;
    let bob = test.login_by_link("bob@example.org").await;
    let save = |cookie: &str, contact: &str, peer: &str| {
        Call::post(
            "/api/update_own_member_data/",
            json!({"member": db_support::submitted_member(contact)}),
        )
        .cookie(cookie)
        .peer(peer)
    };
    let mails = |test: &AuthTest| -> Vec<(String, String)> {
        test.member_mails
            .mails()
            .into_iter()
            .map(|mail| (mail.to, mail.subject))
            .collect()
    };
    let contact: String = "SELECT m.email FROM members m JOIN users u ON u._id = m.user_id \
                           WHERE u.email = 'anna@example.org'"
        .to_string();
    for i in 0..per_hour + 2 {
        let answer = test
            .call(save(
                &anna,
                &format!("kontakt{i}@example.org"),
                "198.51.100.40:1",
            ))
            .await;
        assert_eq!(answer.status, StatusCode::OK, "{}", answer.text());
        let stored: String = test.scalar(&contact).await;
        assert_eq!(
            stored,
            format!("kontakt{i}@example.org"),
            "saved, mail or not"
        );
    }
    let sent = mails(&test);
    assert_eq!(sent.len(), per_hour, "{sent:#?}");
    assert_eq!(
        sent[0],
        (
            "anna@example.org".to_string(),
            "Dein Mitgliedsantrag bei Queer Augsburg wurde eingereicht!".to_string()
        )
    );
    for mail in &sent[1..] {
        assert_eq!(
            mail,
            &(
                "anna@example.org".to_string(),
                "Deine Mitgliedsdaten bei Queer Augsburg wurden aktualisiert!".to_string()
            )
        );
    }
    // The client is used up for every account, and the account from every client.
    let answer = test
        .call(save(&bob, "b@example.org", "198.51.100.40:1"))
        .await;
    assert_eq!(answer.status, StatusCode::OK);
    let answer = test
        .call(save(&anna, "a@example.org", "198.51.100.41:1"))
        .await;
    assert_eq!(answer.status, StatusCode::OK);
    assert_eq!(mails(&test).len(), per_hour);
    // Bob from another client gets his.
    let answer = test
        .call(save(&bob, "b@example.org", "198.51.100.42:1"))
        .await;
    assert_eq!(answer.status, StatusCode::OK);
    assert_eq!(
        mails(&test).last().unwrap().0,
        "bob@example.org".to_string()
    );
    assert_eq!(mails(&test).len(), per_hour + 1);
    // No mail went to a contact address, and none through the login's mailer.
    assert!(test
        .mailer
        .mails()
        .iter()
        .all(|mail| !mail.to.starts_with("kontakt")));
    test.drop().await;
}

/// The member-data mails of the state the server runs with (`AppState::new`, without a test
/// mailer) go over the mail transport's connections outside the login: while one of them holds
/// the only such connection, the login's connection is still free.
#[tokio::test]
async fn the_servers_member_data_mails_leave_the_login_connections_free() {
    let Some(schema) = db_support::TestSchema::new().await else {
        return;
    };
    let db = Arc::new(schema.migrated(4).await);
    let auth = backend::auth::AuthContext::builder(
        auth_support::settings(),
        Arc::new(backend::auth::mail::RecordingMailer::default()),
    )
    .load(&db)
    .await
    .unwrap();
    // Takes the connection and never answers, so the mail keeps it.
    let relay = tokio::net::TcpListener::bind("[::1]:0").await.unwrap();
    let smtp = Arc::new(
        backend::utils::SmtpMail::with_port(
            &backend::config::MailConfig {
                username: "no-reply@example.org".to_string(),
                password: "unused".to_string(),
                smtp_server: "localhost".to_string(),
                from_name: "Queer Augsburg".to_string(),
                from_address: "no-reply@example.org".to_string(),
                user_agent: "qa-test".to_string(),
                reply_to: "vorstand@example.org".to_string(),
                timeout_seconds: 60,
                concurrent_sends: std::num::NonZeroU32::new(1).unwrap(),
            },
            relay.local_addr().unwrap().port(),
        )
        .unwrap(),
    );
    let state = backend::state::AppState::new(db.clone(), Arc::new(auth), smtp.clone());
    let sending = tokio::spawn(state.member_mailer.send(backend::auth::mail::Mail {
        to: "anna@example.org".to_string(),
        subject: "Deine Mitgliedsdaten".to_string(),
        text: "t".to_string(),
        html: "h".to_string(),
    }));
    // A connection is taken before it is opened.
    let (held, _) = tokio::time::timeout(auth_support::DEADLINE, relay.accept())
        .await
        .expect("the member mail connects")
        .unwrap();
    assert_eq!(
        smtp.free_connections(),
        0,
        "the member mail holds its connection"
    );
    assert_eq!(smtp.free_login_connections(), 1, "and not the login's");
    sending.abort();
    drop((held, state));
    db.pool.close().await;
    schema.drop().await;
}

/// A client of its own for each `i` of up to 65,536, as the limits key it.
fn nth_client(i: u32) -> ClientKey {
    ClientKey::Address(std::net::IpAddr::from([
        10,
        0,
        (i / 256) as u8,
        (i % 256) as u8,
    ]))
}

/// A passkey login start that the server's cap refuses takes none of the client's passkey
/// steps: once the cap is used up by others, a client's refused starts leave it every step of
/// its minute for its logins, registrations, renames and deletes.
#[tokio::test]
async fn a_start_refused_by_the_server_cap_takes_no_step_of_the_client() {
    let steps = auth_support::limits().passkey_steps_per_minute.get();
    let Some((test, _clock)) = AuthTest::with_stopped_limits().await else {
        return;
    };
    let limits = test.state.auth.limits();
    let mut taken = 0;
    while limits.check_login_start(nth_client(taken)).is_ok() {
        taken += 1;
    }
    let peer = "[2001:db8:9000::1]:1";
    for _ in 0..3 {
        let refused = test
            .call(Call::post("/api/auth/passkey_login_start/", json!({"email": null})).peer(peer))
            .await;
        assert_eq!(
            refused.status,
            StatusCode::TOO_MANY_REQUESTS,
            "{}",
            refused.text()
        );
    }
    let client = test.state.auth.client_key(
        "2001:db8:9000::1".parse().unwrap(),
        &axum::http::HeaderMap::new(),
    );
    let mut left = 0;
    while limits.check(Limit::PasskeyStep, client).is_ok() {
        left += 1;
        assert!(left <= 2 * steps, "never limited");
    }
    assert_eq!(left, steps);
    test.drop().await;
}

/// The website calls the API from another origin, where a response header that is not
/// CORS-safelisted is hidden from `fetch` unless the server exposes it. The 429's `Retry-After`
/// drives the web's countdown, so it must be exposed.
#[tokio::test]
async fn a_429_lets_the_website_read_its_retry_after() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let request = |i: usize| {
        Call::post(
            "/api/auth/magic_link_request/",
            json!({"email": format!("r{i}@example.org"), "redirect_to": null}),
        )
        .peer("198.51.100.30:1")
    };
    let mut limited = None;
    for i in 0..(auth_support::limits().link_requests_per_minute.get() as usize) + 5 {
        let answer = test.call(request(i)).await;
        if answer.status == StatusCode::TOO_MANY_REQUESTS {
            limited = Some(answer);
            break;
        }
    }
    let limited = limited.expect("limited");
    assert!(limited.headers.contains_key("retry-after"));
    assert_eq!(limited.headers["access-control-allow-origin"], UI_ORIGIN);
    assert_eq!(limited.headers["access-control-allow-credentials"], "true");
    let exposed = limited.headers["access-control-expose-headers"]
        .to_str()
        .unwrap()
        .to_ascii_lowercase();
    assert!(
        exposed.split(',').any(|name| name.trim() == "retry-after"),
        "{exposed}"
    );
    test.drop().await;
}

/// Credentialed CORS goes to the configured origins only. A sibling host, plain http of the
/// website, another site or an opaque origin gets neither `Access-Control-Allow-Origin` nor
/// `Access-Control-Allow-Credentials`, on a request with a live cookie and on its preflight; the
/// website and an allowed origin get both.
#[tokio::test]
async fn other_origins_get_no_credentialed_cors() {
    let Some(test) = AuthTest::with(|s| {
        s.allowed_origins
            .push(WebOrigin::parse("https://other.example").unwrap())
    })
    .await
    else {
        return;
    };
    let anna = test.login_by_link("anna@example.org").await;
    let cors = |answer: &auth_support::Answer| {
        (
            answer
                .headers
                .get("access-control-allow-origin")
                .map(|value| value.to_str().unwrap().to_string()),
            answer
                .headers
                .get("access-control-allow-credentials")
                .map(|value| value.to_str().unwrap().to_string()),
        )
    };
    let preflight = |path: &str, origin: &str| {
        Call::options(path)
            .origin(Some(origin))
            .header("access-control-request-method", "GET")
            .header("access-control-request-headers", "content-type")
    };
    for path in [
        "/api/auth/session/",
        "/api/auth/passkeys/",
        "/api/get_own_user/",
    ] {
        for own in [UI_ORIGIN, "https://other.example"] {
            let answer = test
                .call(Call::get(path).cookie(&anna).origin(Some(own)))
                .await;
            assert_eq!(answer.status, StatusCode::OK, "{path} {own}");
            assert_eq!(
                cors(&answer),
                (Some(own.to_string()), Some("true".to_string())),
                "{path} {own}"
            );
            let answer = test.call(preflight(path, own)).await;
            assert!(answer.status.is_success(), "{path} {own}");
            assert_eq!(
                cors(&answer),
                (Some(own.to_string()), Some("true".to_string())),
                "{path} {own}"
            );
        }
        for foreign in [
            "https://mm.queer-augsburg.de",
            "https://accounts.queer-augsburg.de",
            "http://queer-augsburg.de",
            "https://queer-augsburg.de.evil.example",
            "https://evil.example",
            "null",
        ] {
            let answer = test
                .call(Call::get(path).cookie(&anna).origin(Some(foreign)))
                .await;
            assert_eq!(cors(&answer), (None, None), "{path} {foreign}");
            let answer = test.call(preflight(path, foreign)).await;
            assert_eq!(cors(&answer), (None, None), "{path} {foreign}");
        }
    }
    test.drop().await;
}

/// Every refusal of a route under `/api/auth/` is `{"code", "message"}`: a body that is not
/// the route's, a path or method the login does not have, and a session lookup that failed.
#[tokio::test]
async fn every_refusal_of_the_login_is_its_error_body() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let anna = test.login_by_link("anna@example.org").await;
    let invalid_request = |answer: auth_support::Answer, what: &str| {
        assert_eq!(answer.status, StatusCode::BAD_REQUEST, "{what}");
        assert_eq!(answer.headers["content-type"], "application/json", "{what}");
        assert_eq!(answer.code(), "invalid_request", "{what}");
        assert!(answer.json()["message"].as_str().unwrap().ends_with('.'));
    };
    for (route, body) in [
        (
            "/api/auth/magic_link_request/",
            json!({"redirect_to": null}),
        ),
        ("/api/auth/magic_link_inspect/", json!({"token": 7})),
        ("/api/auth/magic_link_verify/", json!([])),
        ("/api/auth/passkey_login_start/", json!({"email": false})),
        ("/api/auth/passkey_login_finish/", json!({})),
        ("/api/auth/passkey_register_finish/", json!({"name": "x"})),
        ("/api/auth/passkey_rename/", json!({"id": "x"})),
        ("/api/auth/passkey_delete/", json!({"name": 1})),
    ] {
        let answer = test
            .call(
                Call::post(route, body)
                    .cookie(&anna)
                    .peer(&auth_support::passkeys::next_peer()),
            )
            .await;
        invalid_request(answer, route);
    }
    // Not JSON, no JSON content type, too large.
    let route = "/api/auth/magic_link_request/";
    invalid_request(
        test.call(Call::post(route, json!({})).raw_body("{")).await,
        "syntax",
    );
    let answer = test
        .call(
            Call::post(route, json!({}))
                .raw_body("{\"email\": \"a@example.org\"}")
                .header("content-type", "text/plain"),
        )
        .await;
    invalid_request(answer, "content type");
    let huge = format!("{{\"email\": \"{}\"}}", "a".repeat(3 << 20));
    invalid_request(
        test.call(Call::post(route, json!({})).raw_body(&huge))
            .await,
        "size",
    );
    // A path and a method the login does not have.
    invalid_request(
        test.call(Call::post("/api/auth/no_such_route/", json!({})))
            .await,
        "path",
    );
    invalid_request(
        test.call(Call::get("/api/auth/magic_link_request/")).await,
        "method",
    );
    // A session lookup that fails: 500 `internal`, not a text and not "logged out".
    test.db.pool.close().await;
    for call in [
        Call::get("/api/auth/session/").cookie(&anna),
        Call::get("/api/auth/passkeys/").cookie(&anna),
        Call::post("/api/auth/logout/", json!({})).cookie(&anna),
        Call::post("/api/auth/magic_link_verify/", json!({"token": "x"}))
            .cookie(&anna)
            .peer(&auth_support::passkeys::next_peer()),
    ] {
        let answer = test.call(call).await;
        assert_eq!(answer.status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(answer.code(), "internal");
        assert!(answer.set_cookies().is_empty(), "the cookie stays");
    }
    test.drop().await;
}

/// The rate limit runs before anything of the route: a used-up client is refused before its
/// body is read and before its session is looked up (here, a database that does not answer
/// would make every request a 500).
#[tokio::test]
async fn the_rate_limit_comes_before_the_body_and_the_session() {
    let Some((test, _clock)) = AuthTest::with_stopped_limits().await else {
        return;
    };
    let anna = test.login_by_link("anna@example.org").await;
    let allowed = auth_support::limits().passkey_steps_per_minute.get() as usize;
    test.db.pool.close().await;
    let rename = || {
        Call::post("/api/auth/passkey_rename/", json!({"id": "x", "name": "y"}))
            .cookie(&anna)
            .peer("198.51.100.90:1")
    };
    for i in 0..allowed {
        let answer = test.call(rename()).await;
        assert_eq!(answer.code(), "internal", "{i}");
    }
    let answer = test.call(rename()).await;
    assert_eq!(answer.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(answer.code(), "rate_limited");
    // A body that is not one is refused by the limit first, too.
    let allowed = auth_support::limits().link_requests_per_minute.get() as usize;
    let garbage = || {
        Call::post("/api/auth/magic_link_request/", json!({}))
            .raw_body("{")
            .peer("198.51.100.91:1")
    };
    for _ in 0..allowed {
        assert_eq!(test.call(garbage()).await.code(), "invalid_request");
    }
    assert_eq!(test.call(garbage()).await.code(), "rate_limited");
    test.drop().await;
}

/// `/docs` loads its script from a CDN on the API's own origin, where the session cookie
/// lives: a development server only. The JSON it reads stays.
#[tokio::test]
async fn the_api_reference_is_served_on_a_dev_server_only() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let answer = test.call(Call::get("/docs")).await;
    assert_eq!(answer.status, StatusCode::NOT_FOUND);
    let answer = test.call(Call::get("/openapi.json")).await;
    assert_eq!(answer.status, StatusCode::OK);
    assert!(answer.json()["paths"]["/api/auth/session/"].is_object());
    test.drop().await;
    let Some(test) = AuthTest::with(|s| s.dev_enabled = true).await else {
        return;
    };
    let answer = test.call(Call::get("/docs")).await;
    assert_eq!(answer.status, StatusCode::OK);
    assert!(answer.headers["content-type"]
        .to_str()
        .unwrap()
        .starts_with("text/html"));
    assert!(answer.text().contains("/api/auth/session/"));
    test.drop().await;
}

/// The Interossea login's leftover routes, and the header of its requests in CORS, exist only
/// while `auth.interosseaLegacyRoutes` is on.
#[tokio::test]
async fn the_interossea_routes_exist_only_with_their_switch() {
    let preflight = || {
        Call::options("/api/get_own_user/")
            .origin(Some(UI_ORIGIN))
            .header("access-control-request-method", "GET")
            .header("access-control-request-headers", "interosseauserassertion")
    };
    let allows_the_header = |answer: &auth_support::Answer| {
        answer
            .headers
            .get("access-control-allow-headers")
            .is_some_and(|value| {
                value
                    .to_str()
                    .unwrap()
                    .to_lowercase()
                    .contains("interosseauserassertion")
            })
    };
    for legacy in [false, true] {
        let Some(test) = AuthTest::with(|s| s.legacy_routes = legacy).await else {
            return;
        };
        let anna = test.login_by_link("anna@example.org").await;
        let answers = [
            test.call(Call::get("/api/get_assertion_validity_seconds/"))
                .await,
            test.call(Call::post("/api/get_session_cookie/", json!({})).cookie(&anna))
                .await,
            test.call(Call::post("/api/create_own_user/", json!({})).cookie(&anna))
                .await,
        ];
        for answer in answers {
            if legacy {
                assert_eq!(answer.status, StatusCode::OK);
            } else {
                assert_eq!(
                    (answer.status, answer.text().as_str()),
                    (StatusCode::NOT_FOUND, "Not found")
                );
            }
        }
        assert_eq!(allows_the_header(&test.call(preflight()).await), legacy);
        test.drop().await;
    }
}

/// Of many requests using one link at once, on a runtime with threads and a pool whose
/// connections are open already, exactly one logs in; the others are told it was used.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn of_parallel_requests_using_one_link_exactly_one_logs_in() {
    const PARALLEL: usize = 8;
    let Some(test) = AuthTest::with_connections(PARALLEL as u32, |_| {}, |auth, _| auth).await
    else {
        return;
    };
    // Every connection of the pool open before the first round.
    let warm: Vec<_> = (0..PARALLEL)
        .map(|_| {
            let pool = test.db.pool.clone();
            tokio::spawn(async move {
                sqlx::query("SELECT pg_sleep(0.05)")
                    .execute(&pool)
                    .await
                    .unwrap()
            })
        })
        .collect();
    for warming in warm {
        warming.await.unwrap();
    }
    for round in 0..10 {
        let email = format!("race{round}@example.org");
        let answer = test
            .call(
                Call::post(
                    "/api/auth/magic_link_request/",
                    json!({"email": email, "redirect_to": null}),
                )
                .peer(&auth_support::passkeys::next_peer()),
            )
            .await;
        assert_eq!(answer.status, StatusCode::ACCEPTED);
        let token = test.link_token(round + 1);
        let barrier = Arc::new(tokio::sync::Barrier::new(PARALLEL));
        let uses: Vec<_> = (0..PARALLEL)
            .map(|_| {
                let (router, barrier, token) = (test.router(), barrier.clone(), token.clone());
                tokio::spawn(async move {
                    let call = Call::post("/api/auth/magic_link_verify/", json!({"token": token}))
                        .peer(&auth_support::passkeys::next_peer());
                    barrier.wait().await;
                    call.send(router).await
                })
            })
            .collect();
        let (mut logged_in, mut used) = (0, 0);
        for use_ in uses {
            let answer = use_.await.unwrap();
            match answer.status {
                StatusCode::OK => {
                    assert!(answer.session_cookie().is_some());
                    logged_in += 1;
                }
                StatusCode::GONE => {
                    assert_eq!(answer.code(), "link_used");
                    used += 1;
                }
                other => panic!("{other}: {}", answer.text()),
            }
        }
        assert_eq!((logged_in, used), (1, PARALLEL - 1), "round {round}");
        let sessions: i64 = test
            .scalar(&format!(
                "SELECT count(*) FROM sessions s JOIN users u ON u._id = s.user_id \
                 WHERE u.email = '{email}'"
            ))
            .await;
        assert_eq!(sessions, 1, "round {round}");
    }
    test.drop().await;
}

/// The minute's housekeeping forgets the rate limits' clients whose allowance is full again,
/// so a scan from many addresses is not remembered for an hour.
#[tokio::test]
async fn the_minute_housekeeping_forgets_clients_with_a_full_allowance() {
    let Some((test, clock)) = AuthTest::with_stopped_limits().await else {
        return;
    };
    for i in 0..50 {
        let answer = test
            .call(
                Call::post(
                    "/api/auth/magic_link_inspect/",
                    json!({"token": "not a token"}),
                )
                .peer(&format!("[2001:db8:{:x}::1]:1", 0x7000 + i)),
            )
            .await;
        assert_eq!(answer.code(), "link_invalid");
    }
    let limits = test.state.auth.limits();
    // Each client and its site.
    assert_eq!(limits.len(), 100);
    let minute = |at: i64| {
        let (db, auth) = (test.db.clone(), test.state.auth.clone());
        async move {
            backend::auth::housekeeping::every_minute(&db, &auth, at)
                .await
                .unwrap()
                .finished()
                .await
        }
    };
    minute(backend::auth::now_ms()).await;
    assert_eq!(limits.len(), 100, "still counting");
    clock.advance(std::time::Duration::from_secs(60));
    minute(backend::auth::now_ms()).await;
    assert!(limits.is_empty());
    test.drop().await;
}
