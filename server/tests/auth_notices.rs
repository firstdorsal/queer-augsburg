//! The notice mails about changes to an account (`auth/notices.rs`): when they go out, what
//! they name, and what becomes of them when the mail server fails, hangs or refuses, through
//! the store, the housekeeping and the passkey routes.

#![forbid(unsafe_code)]

use auth_support::passkeys::{authenticator, register};
use auth_support::store::{
    all_at_once, ceremony_left, expired_ceremony, notices_of, passkey_change, passkey_id,
    session_of, software_passkey, warmed, AT_ONCE, MINUTE, T0,
};
use auth_support::{
    eventually, AuthTest, Call, MailFate, PASSKEYS_CHANGED, PASSKEY_ADDED, PASSKEY_REMOVED,
};
use axum::http::StatusCode;
use serde_json::json;
use std::sync::Arc;

mod auth_support;
mod db_support;
mod drop_guard;

/// The housekeeping on a 100 ms minute and a clock standing at `T0`.
fn fast_minutes(test: &AuthTest) -> [tokio::task::JoinHandle<()>; 2] {
    use backend::auth::housekeeping::{spawn_with, Schedule};
    use std::time::Duration;
    spawn_with(
        test.db.clone(),
        test.state.auth.clone(),
        Schedule {
            minute: Duration::from_millis(100),
            hour: Duration::from_secs(3600),
            now: Arc::new(|| T0),
        },
    )
}

/// A notice mail that does not end holds up no later run of the minute's housekeeping: the
/// ceremony purge, which the privacy notice promises within a minute of expiry, comes with the
/// next runs.
#[tokio::test]
async fn a_hanging_notice_mail_does_not_hold_up_the_ceremony_purge() {
    let Some((test, mailer)) =
        AuthTest::with_mail_fates(&[("hang@example.org", MailFate::Hang)]).await
    else {
        return;
    };
    let db = &test.db;
    let (user_session, user, _) = session_of(db, "hang@example.org", T0).await;
    db.register_passkey(&user, user_session, &software_passkey(), "Eins", T0)
        .await
        .unwrap()
        .unwrap();
    let timers = fast_minutes(&test);
    // The first run started the notice mail, which hangs.
    assert!(eventually(|| async { mailer.tries("hang@example.org") == 1 }).await);
    let expired = expired_ceremony(db, T0).await;
    assert!(
        eventually(|| async { !ceremony_left(db, &expired).await }).await,
        "the purge came while the mail hung"
    );
    for timer in timers {
        timer.abort();
    }
    test.drop().await;
}

/// One account's notice mail that does not end holds up no other account's notice that
/// becomes due meanwhile.
#[tokio::test]
async fn another_accounts_notice_goes_out_while_one_mail_hangs() {
    let Some((test, mailer)) =
        AuthTest::with_mail_fates(&[("hang@example.org", MailFate::Hang)]).await
    else {
        return;
    };
    let db = &test.db;
    let (hanging_session, hanging, _) = session_of(db, "hang@example.org", T0).await;
    let (other_session, other, _) = session_of(db, "other@example.org", T0).await;
    db.register_passkey(&hanging, hanging_session, &software_passkey(), "Eins", T0)
        .await
        .unwrap()
        .unwrap();
    let timers = fast_minutes(&test);
    assert!(eventually(|| async { mailer.tries("hang@example.org") == 1 }).await);
    db.register_passkey(&other, other_session, &software_passkey(), "Zwei", T0)
        .await
        .unwrap()
        .unwrap();
    assert!(
        eventually(|| async { test.count_to("other@example.org", PASSKEY_ADDED) == 1 }).await,
        "the other account was told while the first mail hung"
    );
    let mail = test.mails_to("other@example.org", PASSKEY_ADDED, 1);
    assert!(mail[0]
        .text
        .contains("der Passkey „Zwei“ als zweiter Schritt bei der Anmeldung hinzugefügt"));
    assert_eq!(
        mailer.tries("hang@example.org"),
        1,
        "the hung one is not sent again"
    );
    for timer in timers {
        timer.abort();
    }
    test.drop().await;
}

/// A notice mail that ran out of the mail transport's time was cancelled with its connection:
/// it is given back like a failed one, for a try a minute later, not kept claimed.
#[tokio::test]
async fn a_notice_mail_that_ran_out_of_time_is_tried_again_like_a_failed_one() {
    use backend::auth::housekeeping::every_minute;
    let Some((test, mailer)) =
        AuthTest::with_mail_fates(&[("slow@example.org", MailFate::TimeOut)]).await
    else {
        return;
    };
    let db = &test.db;
    let (user_session, user, _) = session_of(db, "slow@example.org", T0).await;
    db.register_passkey(&user, user_session, &software_passkey(), "Eins", T0)
        .await
        .unwrap()
        .unwrap();
    let work = every_minute(db, &test.state.auth, T0)
        .await
        .unwrap()
        .finished()
        .await;
    assert_eq!(work.notice_mails, 0);
    assert_eq!(mailer.tries("slow@example.org"), 1);
    assert_eq!(
        notices_of(db, &user).await,
        [("Eins".to_string(), None, None, Some(T0 + MINUTE))]
    );
    assert!(db
        .users_with_due_notices(T0 + MINUTE - 1)
        .await
        .unwrap()
        .is_empty());
    assert_eq!(
        db.users_with_due_notices(T0 + MINUTE).await.unwrap(),
        std::slice::from_ref(&user)
    );
    test.drop().await;
}

/// An account without a login email (removed by hand) has nobody to tell; its notices are marked as
/// mailed without a mail, so they are not claimed again every 5 minutes and the hourly purge
/// removes them.
#[tokio::test]
async fn a_notice_of_an_account_without_login_email_is_marked_and_never_sent() {
    use backend::auth::housekeeping::every_minute;
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let db = &test.db;
    let (user_session, user, _) = session_of(db, "gone@example.org", T0).await;
    db.register_passkey(&user, user_session, &software_passkey(), "Eins", T0)
        .await
        .unwrap()
        .unwrap();
    test.execute(&format!(
        "UPDATE users SET email = NULL, email_verified_at = NULL WHERE _id = '{user}'"
    ))
    .await;
    let work = every_minute(db, &test.state.auth, T0)
        .await
        .unwrap()
        .finished()
        .await;
    assert_eq!(work.notice_mails, 0);
    assert_eq!(
        notices_of(db, &user).await,
        [("Eins".to_string(), Some(T0), Some(T0), None)]
    );
    let later = every_minute(db, &test.state.auth, T0 + 6 * MINUTE)
        .await
        .unwrap();
    assert!(later.notice_sends.is_empty(), "taken again");
    assert!(test.mailer.mails().is_empty());
    test.drop().await;
}

/// Every account that is due gets its notice in the same run, also when another account's mail
/// fails.
#[tokio::test]
async fn every_due_account_gets_its_notice_in_the_same_minute() {
    use backend::auth::housekeeping::every_minute;
    let Some((test, mailer)) = AuthTest::with_mail_fates(&[(
        "b@example.org",
        MailFate::Fail("smtp 451 4.3.0 try again later"),
    )])
    .await
    else {
        return;
    };
    let db = &test.db;
    let mut users = Vec::new();
    for email in ["a@example.org", "b@example.org", "c@example.org"] {
        let (user_session, user, _) = session_of(db, email, T0).await;
        db.register_passkey(&user, user_session, &software_passkey(), "Eins", T0)
            .await
            .unwrap()
            .unwrap();
        users.push(user);
    }
    let work = every_minute(db, &test.state.auth, T0)
        .await
        .unwrap()
        .finished()
        .await;
    assert_eq!(work.notice_mails, 2);
    for told in ["a@example.org", "c@example.org"] {
        test.mails_to(told, PASSKEY_ADDED, 1);
    }
    assert_eq!(mailer.tries("b@example.org"), 1);
    assert_eq!(
        notices_of(db, &users[1]).await,
        [("Eins".to_string(), None, None, Some(T0 + MINUTE))]
    );
    test.drop().await;
}

/// A notice mail that keeps failing (a login address mailcow refuses) is tried less and less
/// often, at most every 10 minutes, and the change, with the passkey's name, is given up a day
/// after it.
#[tokio::test]
async fn a_notice_mail_that_keeps_failing_is_tried_less_often_and_given_up_after_a_day() {
    use backend::auth::housekeeping::every_minute;
    const GONE: &str = "gone@example.org";
    let Some((test, mailer)) =
        AuthTest::with_mail_fates(&[(GONE, MailFate::Fail("smtp 550 5.1.1 recipient rejected"))])
            .await
    else {
        return;
    };
    let db = &test.db;
    let (user_session, user, _) = session_of(db, GONE, T0).await;
    db.register_passkey(&user, user_session, &software_passkey(), "Hintertür", T0)
        .await
        .unwrap()
        .unwrap();
    let mut tried_at = Vec::new();
    for minute in 0..=24 * 60 + 30 {
        let before = mailer.tries(GONE);
        every_minute(db, &test.state.auth, T0 + minute * MINUTE)
            .await
            .unwrap()
            .finished()
            .await;
        if mailer.tries(GONE) > before {
            tried_at.push(minute);
        }
    }
    // As long as the change waited, at least a minute, at most 10, until it is a day old.
    let mut expected = vec![0, 1, 2, 4, 8];
    expected.extend((16..=24 * 60 + 10).step_by(10));
    assert_eq!(tried_at, expected);
    assert_eq!(tried_at.len(), 149);
    assert!(notices_of(db, &user).await.is_empty(), "given up");
    test.drop().await;
}

/// A login email the mailer cannot address at all is given up at once, without a try.
#[tokio::test]
async fn a_notice_to_a_login_email_the_mailer_cannot_address_is_given_up_at_once() {
    use backend::auth::housekeeping::every_minute;
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let db = &test.db;
    let (user_session, user, _) = session_of(db, "odd@example.org", T0).await;
    db.register_passkey(&user, user_session, &software_passkey(), "Eins", T0)
        .await
        .unwrap()
        .unwrap();
    test.execute(&format!(
        "UPDATE users SET email = 'odd@@example.org' WHERE _id = '{user}'"
    ))
    .await;
    let work = every_minute(db, &test.state.auth, T0)
        .await
        .unwrap()
        .finished()
        .await;
    assert_eq!(work.notice_mails, 0);
    assert!(notices_of(db, &user).await.is_empty());
    assert!(test.mailer.mails().is_empty());
    test.drop().await;
}

/// What becomes of notices whose mail did not go out. A claim nobody finished stays until it is
/// old; a failed send waits as long as its oldest change had waited (at least a minute, at most
/// 10); a change a day old is given up whatever is asked, a younger one of the same mail is
/// not; one that can never be mailed is given up at once.
#[tokio::test]
async fn failed_notices_wait_the_longer_the_older_they_are_and_go_after_a_day() {
    use backend::auth::store::{FailedNotices, NoticeRetry};
    use backend::auth::{NOTICE_CLAIM_MS, NOTICE_GIVE_UP_MS, NOTICE_RETRY_MAX_MS};
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let db = &test.db;
    let (user_session, user, _) = session_of(db, "f@example.org", T0).await;
    db.register_passkey(&user, user_session, &software_passkey(), "Alt", T0)
        .await
        .unwrap()
        .unwrap();
    let failed = |taken, retry| async move { db.notices_failed(&taken, retry).await.unwrap() };
    let waiting = |waiting| FailedNotices {
        given_up: 0,
        waiting,
    };
    // The server stopped while sending: the claim stays until it is old.
    db.take_account_notices(&user, T0).await.unwrap().unwrap();
    let old = T0 + NOTICE_CLAIM_MS;
    assert_eq!(db.take_account_notices(&user, old - 1).await.unwrap(), None);
    // Failed 5 minutes after the change: 5 minutes later again.
    let taken = db.take_account_notices(&user, old).await.unwrap().unwrap();
    assert_eq!(taken.retry_at(), old + NOTICE_CLAIM_MS);
    assert_eq!(failed(taken, NoticeRetry::Later).await, waiting(1));
    let retry = old + NOTICE_CLAIM_MS;
    assert_eq!(
        db.take_account_notices(&user, retry - 1).await.unwrap(),
        None
    );
    assert!(db
        .users_with_due_notices(retry - 1)
        .await
        .unwrap()
        .is_empty());
    // A day after the first change, with a new one: the old one goes, the new one waits on.
    let day = T0 + NOTICE_GIVE_UP_MS;
    db.register_passkey(
        &user,
        user_session,
        &software_passkey(),
        "Neu",
        day - MINUTE,
    )
    .await
    .unwrap()
    .unwrap();
    let taken = db.take_account_notices(&user, day).await.unwrap().unwrap();
    assert_eq!(taken.notices.len(), 2);
    assert_eq!(taken.retry_at(), day + NOTICE_RETRY_MAX_MS);
    assert_eq!(
        failed(taken, NoticeRetry::Later).await,
        FailedNotices {
            given_up: 1,
            waiting: 1
        }
    );
    assert_eq!(
        notices_of(db, &user).await,
        [(
            "Neu".to_string(),
            None,
            None,
            Some(day + NOTICE_RETRY_MAX_MS)
        )]
    );
    // Never: given up, however young.
    let taken = db
        .take_account_notices(&user, day + NOTICE_RETRY_MAX_MS)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        failed(taken, NoticeRetry::Never).await,
        FailedNotices {
            given_up: 1,
            waiting: 0
        }
    );
    assert!(notices_of(db, &user).await.is_empty());
    test.drop().await;
}

/// Every change of an account's passkeys is written with the change; the first goes out at once,
/// the ones within the next 10 minutes wait and go together once they are due. Nothing is lost and
/// nothing is taken twice.
#[tokio::test]
async fn passkey_notices_go_out_at_most_once_in_ten_minutes_and_none_is_lost() {
    use backend::auth::mail::PasskeyChange::{Added, Removed};
    use backend::auth::NOTICE_INTERVAL_MS;
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let db = &test.db;
    let (user_session, user, _) = session_of(db, "n@example.org", T0).await;
    let (other_session, other, _) = session_of(db, "o@example.org", T0).await;
    let added = |at: i64, name: &'static str| {
        let user = user.clone();
        async move {
            db.register_passkey(&user, user_session, &software_passkey(), name, at)
                .await
                .unwrap()
                .unwrap()
        }
    };
    let first = added(T0, "Erster").await;
    let taken = db.take_account_notices(&user, T0).await.unwrap().unwrap();
    assert_eq!(db.notices_mailed(&taken).await.unwrap(), 1);
    assert_eq!(taken.to.as_deref(), Some("n@example.org"));
    assert_eq!(
        taken.notices.iter().map(passkey_change).collect::<Vec<_>>(),
        [(Added, "Erster", T0)]
    );
    // Nothing more waits.
    assert_eq!(db.take_account_notices(&user, T0).await.unwrap(), None);
    // Within the interval: written, but it waits.
    added(T0 + MINUTE, "Zweiter").await;
    let deleted = db
        .delete_passkey(
            &user,
            user_session,
            &passkey_id(&first.info.id),
            T0 + 2 * MINUTE,
        )
        .await;
    assert_eq!(deleted.unwrap().unwrap().name, "Erster");
    let due = T0 + NOTICE_INTERVAL_MS;
    assert_eq!(db.take_account_notices(&user, due - 1).await.unwrap(), None);
    assert!(db.users_with_due_notices(due - 1).await.unwrap().is_empty());
    // Another account is not held back by this one.
    db.register_passkey(
        &other,
        other_session,
        &software_passkey(),
        "Fremd",
        T0 + MINUTE,
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(
        db.users_with_due_notices(due - 1).await.unwrap(),
        std::slice::from_ref(&other)
    );
    // Due: both accounts, and this one's two changes in one, oldest first.
    let mut both = vec![user.clone(), other.clone()];
    both.sort();
    assert_eq!(db.users_with_due_notices(due).await.unwrap(), both);
    let taken = db.take_account_notices(&user, due).await.unwrap().unwrap();
    assert_eq!(
        taken.notices.iter().map(passkey_change).collect::<Vec<_>>(),
        [
            (Added, "Zweiter", T0 + MINUTE),
            (Removed, "Erster", T0 + 2 * MINUTE)
        ]
    );
    assert_eq!(db.take_account_notices(&user, due).await.unwrap(), None);
    assert_eq!(db.notices_mailed(&taken).await.unwrap(), 2);
    // An account without a login email takes them all the same: nobody to tell.
    test.execute(&format!(
        "UPDATE users SET email = NULL, email_verified_at = NULL WHERE _id = '{other}'"
    ))
    .await;
    let taken = db.take_account_notices(&other, due).await.unwrap().unwrap();
    assert_eq!((taken.to, taken.notices.len()), (None, 1));
    test.drop().await;
}

/// One account, two recipients: the passkey notices go to the login email the account has
/// when the mail goes out, the notice of a changed login email to the old address. Each
/// recipient has its own mail and its own interval: a mail to one holds back nothing for the
/// other, and each is taken by itself.
#[tokio::test]
async fn an_accounts_notices_to_two_recipients_are_two_mails_with_their_own_intervals() {
    use backend::auth::mail::{AccountChange, PasskeyChange::Added};
    use backend::auth::store::{LoginEmailChange, LoginEmailChanged};
    use backend::auth::NOTICE_INTERVAL_MS;
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let db = &test.db;
    let (user_session, user, _) = session_of(db, "alt@example.org", T0).await;
    let added = |at: i64, name: &'static str| {
        let user = user.clone();
        async move {
            db.register_passkey(&user, user_session, &software_passkey(), name, at)
                .await
                .unwrap()
                .unwrap();
        }
    };
    added(T0, "Eins").await;
    let taken = db.take_account_notices(&user, T0).await.unwrap().unwrap();
    assert_eq!(taken.to.as_deref(), Some("alt@example.org"));
    assert_eq!(db.notices_mailed(&taken).await.unwrap(), 1);
    // A minute later the owner changes the address, and a passkey is added: the account's
    // login email had its mail a minute ago, the old address has none yet.
    assert!(matches!(
        db.change_login_email(
            &user,
            "neu@example.org",
            LoginEmailChange::default(),
            T0 + MINUTE
        )
        .await
        .unwrap(),
        LoginEmailChanged::Changed { .. }
    ));
    added(T0 + MINUTE, "Zwei").await;
    let now = T0 + 2 * MINUTE;
    assert_eq!(
        db.users_with_due_notices(now).await.unwrap(),
        std::slice::from_ref(&user)
    );
    let to_old = db.take_account_notices(&user, now).await.unwrap().unwrap();
    assert_eq!(to_old.to.as_deref(), Some("alt@example.org"));
    assert_eq!(
        to_old
            .notices
            .iter()
            .map(|notice| (notice.change.clone(), notice.at_ms))
            .collect::<Vec<_>>(),
        [(AccountChange::LoginEmailChanged, T0 + MINUTE)]
    );
    // The new address's notice waits for the login email's interval, the old address's mail
    // is being sent: nothing else is due.
    assert_eq!(db.take_account_notices(&user, now).await.unwrap(), None);
    assert!(db.users_with_due_notices(now).await.unwrap().is_empty());
    assert_eq!(db.notices_mailed(&to_old).await.unwrap(), 1);
    // Once the login email's interval is over, its notice goes to the address it has now,
    // although the old address had a mail less than an interval ago.
    let due = T0 + NOTICE_INTERVAL_MS;
    assert_eq!(db.take_account_notices(&user, due - 1).await.unwrap(), None);
    let to_new = db.take_account_notices(&user, due).await.unwrap().unwrap();
    assert_eq!(to_new.to.as_deref(), Some("neu@example.org"));
    assert_eq!(
        to_new
            .notices
            .iter()
            .map(passkey_change)
            .collect::<Vec<_>>(),
        [(Added, "Zwei", T0 + MINUTE)]
    );
    assert_eq!(db.notices_mailed(&to_new).await.unwrap(), 1);
    // A second change of the address within the old address's interval: the address it left
    // ("neu") is a recipient of its own, with no interval running; "alt" is not told again.
    assert!(matches!(
        db.change_login_email(
            &user,
            "dritte@example.org",
            LoginEmailChange::default(),
            due
        )
        .await
        .unwrap(),
        LoginEmailChanged::Changed { .. }
    ));
    let to_second_old = db.take_account_notices(&user, due).await.unwrap().unwrap();
    assert_eq!(to_second_old.to.as_deref(), Some("neu@example.org"));
    assert_eq!(db.take_account_notices(&user, due).await.unwrap(), None);
    test.drop().await;
}

/// The notices count as mailed only once their mail went out. Taken for a mail, they are
/// claimed: nobody else takes the account's notices meanwhile. A failed send gives them back
/// for a try a minute later; a claim nobody finished (the server stopped while sending) is
/// taken over once it is `NOTICE_CLAIM_MS` old, and the old claim can then mark nothing. The
/// interval counts from the mail that went out.
#[tokio::test]
async fn a_passkey_notice_counts_as_mailed_only_once_its_mail_went_out() {
    use backend::auth::store::{FailedNotices, NoticeRetry};
    use backend::auth::{NOTICE_CLAIM_MS, NOTICE_INTERVAL_MS};
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let db = &test.db;
    let (user_session, user, _) = session_of(db, "f@example.org", T0).await;
    db.register_passkey(&user, user_session, &software_passkey(), "Hintertür", T0)
        .await
        .unwrap()
        .unwrap();
    let waiting = || async {
        let n: i64 = test
            .scalar("SELECT count(*) FROM account_notices WHERE mailed_at IS NULL")
            .await;
        n
    };
    // Taken, then the send failed: given back, waiting, due again a minute later.
    let failed = db.take_account_notices(&user, T0).await.unwrap().unwrap();
    assert_eq!(db.take_account_notices(&user, T0).await.unwrap(), None);
    assert!(db.users_with_due_notices(T0).await.unwrap().is_empty());
    assert_eq!(
        db.notices_failed(&failed, NoticeRetry::Later)
            .await
            .unwrap(),
        FailedNotices {
            given_up: 0,
            waiting: 1
        }
    );
    assert_eq!(waiting().await, 1);
    let next = T0 + MINUTE;
    assert_eq!(
        db.take_account_notices(&user, next - 1).await.unwrap(),
        None
    );
    assert!(db
        .users_with_due_notices(next - 1)
        .await
        .unwrap()
        .is_empty());
    assert_eq!(
        db.users_with_due_notices(next).await.unwrap(),
        std::slice::from_ref(&user)
    );
    // Taken again, and the server stops while sending: nobody takes it while the claim is
    // young, then it is taken over, and the stale claim marks nothing.
    let stale = db.take_account_notices(&user, next).await.unwrap().unwrap();
    assert_eq!(stale.ids, failed.ids);
    let young = next + NOTICE_CLAIM_MS - 1;
    assert_eq!(db.take_account_notices(&user, young).await.unwrap(), None);
    assert!(db.users_with_due_notices(young).await.unwrap().is_empty());
    let old = young + 1;
    assert_eq!(
        db.users_with_due_notices(old).await.unwrap(),
        std::slice::from_ref(&user)
    );
    let retried = db.take_account_notices(&user, old).await.unwrap().unwrap();
    assert_eq!(retried.ids, failed.ids);
    assert_eq!(db.notices_mailed(&stale).await.unwrap(), 0);
    assert_eq!(
        db.notices_failed(&stale, NoticeRetry::Later).await.unwrap(),
        FailedNotices::default()
    );
    assert_eq!(waiting().await, 1);
    // Sent: mailed at its claim's time, and the interval counts from there.
    assert_eq!(db.notices_mailed(&retried).await.unwrap(), 1);
    assert_eq!(waiting().await, 0);
    let mailed_at: i64 = test.scalar("SELECT mailed_at FROM account_notices").await;
    assert_eq!(mailed_at, old);
    db.register_passkey(
        &user,
        user_session,
        &software_passkey(),
        "Zweiter",
        old + MINUTE,
    )
    .await
    .unwrap()
    .unwrap();
    let due = old + NOTICE_INTERVAL_MS;
    assert_eq!(db.take_account_notices(&user, due - 1).await.unwrap(), None);
    assert!(db.take_account_notices(&user, due).await.unwrap().is_some());
    test.drop().await;
}

/// Many changes of one account at once, each followed by a mail for it: exactly one mail per
/// interval. Each caller's change commits before it takes, so without the takers' lock one
/// whose statement started before another's mail committed would mail its own change too.
#[tokio::test(flavor = "multi_thread", worker_threads = 16)]
async fn concurrent_changes_get_one_passkey_notice_mail() {
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let (_, user, _) = session_of(&test.db, "c@example.org", T0).await;
    let db = warmed(&test).await;
    for round in 0..10 {
        let at = T0 + round * backend::auth::NOTICE_INTERVAL_MS;
        let taken = all_at_once(|i| {
            let (db, user) = (db.clone(), user.clone());
            async move {
                sqlx::query(
                    "INSERT INTO account_notices (user_id, kind, detail, changed_at) \
                     VALUES ($1, 'PasskeyAdded', $2, $3)",
                )
                .bind(&user)
                .bind(format!("n{i}"))
                .bind(at)
                .execute(&db.pool)
                .await
                .unwrap();
                let taken = db.take_account_notices(&user, at).await.unwrap();
                if let Some(taken) = &taken {
                    db.notices_mailed(taken).await.unwrap();
                }
                taken
            }
        })
        .await;
        assert_eq!(
            taken.iter().filter(|t| t.is_some()).count(),
            1,
            "round {round}"
        );
    }
    // Every change is mailed or still waits: none lost.
    let (mailed, waiting): (i64, i64) = sqlx::query_as(
        "SELECT count(*) FILTER (WHERE mailed_at IS NOT NULL), \
                count(*) FILTER (WHERE mailed_at IS NULL) FROM account_notices",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(mailed + waiting, 10 * AT_ONCE as i64);
    db.pool.close().await;
    test.drop().await;
}

/// The notices are the only sign of a passkey added on a borrowed device, so a stranger who
/// uses up the server's mail budget must not hold them back: they go to the account's own
/// address and never touch the budget. Picked by recipient and subject, so the flood's own
/// mails cannot stand in for them.
#[tokio::test]
async fn passkey_notices_go_out_with_the_mail_budget_used_up() {
    let Some((test, _clock)) = AuthTest::with_stopped_limits().await else {
        return;
    };
    let anna = test.login_by_link("anna@example.org").await;
    test.flood_mail_budget().await;
    let mut phone = authenticator();
    register(&test, &anna, &mut phone, "Fremdes Handy").await;
    let added = test.mails_to("anna@example.org", PASSKEY_ADDED, 1);
    assert!(added[0]
        .text
        .contains("der Passkey „Fremdes Handy“ als zweiter Schritt bei der Anmeldung hinzugefügt"));
    let list = test
        .call(Call::get("/api/auth/passkeys/").cookie(&anna))
        .await
        .json();
    let id = list["passkeys"][0]["id"].as_str().unwrap().to_string();
    let answer = test
        .call(Call::post("/api/auth/passkey_delete/", json!({"id": id})).cookie(&anna))
        .await;
    assert_eq!(answer.status, StatusCode::NO_CONTENT);
    let removed = test
        .notices_when_due("anna@example.org", PASSKEY_REMOVED)
        .await;
    assert!(removed
        .text
        .contains("der Passkey „Fremdes Handy“ entfernt"));
    test.drop().await;
}

/// The notice is the only sign that someone added a passkey: a send that fails (mailcow away
/// for a moment) gives it back, and it is no last notice of the account, so the next minute's
/// housekeeping sends it, exactly once.
#[tokio::test]
async fn a_notice_whose_mail_failed_goes_out_with_the_next_minute() {
    use backend::auth::{housekeeping, now_ms};
    let Some((test, mailer)) = AuthTest::with_mail_fates(&[]).await else {
        return;
    };
    let anna = test.login_by_link("anna@example.org").await;
    mailer.set_fate(
        "anna@example.org",
        MailFate::FailTimes(1, "smtp 451 4.3.0 try again later"),
    );
    register(&test, &anna, &mut authenticator(), "Hintertür").await;
    assert_eq!(
        mailer.tries("anna@example.org"),
        2,
        "the link and the notice"
    );
    test.notice_sends_ended().await;
    test.mails_to("anna@example.org", PASSKEY_ADDED, 0);
    let waiting: i64 = test
        .scalar("SELECT count(*) FROM account_notices WHERE mailed_at IS NULL")
        .await;
    assert_eq!(waiting, 1);
    // The next minute: due at once, the failed mail is no last notice of the account.
    let work = housekeeping::every_minute(&test.db, &test.state.auth, now_ms() + 60_000)
        .await
        .unwrap()
        .finished()
        .await;
    assert_eq!(work.notice_mails, 1);
    let mail = test.mails_to("anna@example.org", PASSKEY_ADDED, 1);
    assert!(mail[0]
        .text
        .contains("der Passkey „Hintertür“ als zweiter Schritt bei der Anmeldung hinzugefügt"));
    // And never again.
    let work = housekeeping::every_minute(&test.db, &test.state.auth, now_ms() + 11 * 60_000)
        .await
        .unwrap()
        .finished()
        .await;
    assert_eq!(work.notice_mails, 0);
    test.mails_to("anna@example.org", PASSKEY_ADDED, 1);
    test.drop().await;
}

/// A send that never ends (the server stopped while sending) keeps its notices claimed, and
/// nobody sends them meanwhile; once the claim is old, they are sent again.
#[tokio::test]
async fn a_notice_whose_mail_never_ended_goes_out_once_its_claim_is_old() {
    use backend::auth::{housekeeping, now_ms, NOTICE_CLAIM_MS};
    let Some((test, mailer)) = AuthTest::with_mail_fates(&[]).await else {
        return;
    };
    let anna = test.login_by_link("anna@example.org").await;
    mailer.set_fate("anna@example.org", MailFate::Hang);
    let before = now_ms();
    register(&test, &anna, &mut authenticator(), "Hintertür").await;
    // Claimed and handed over before the answer; the send hangs.
    assert_eq!(
        mailer.tries("anna@example.org"),
        2,
        "the link and the notice"
    );
    let claimed: i64 = test
        .scalar(
            "SELECT count(*) FROM account_notices WHERE claimed_at IS NOT NULL \
             AND mailed_at IS NULL",
        )
        .await;
    assert_eq!(claimed, 1);
    mailer.clear_fate("anna@example.org");
    let young = before + NOTICE_CLAIM_MS - 60_000;
    let work = housekeeping::every_minute(&test.db, &test.state.auth, young)
        .await
        .unwrap()
        .finished()
        .await;
    assert_eq!(work.notice_mails, 0);
    assert_eq!(mailer.tries("anna@example.org"), 2);
    let old = now_ms() + NOTICE_CLAIM_MS;
    let work = housekeeping::every_minute(&test.db, &test.state.auth, old)
        .await
        .unwrap()
        .finished()
        .await;
    assert_eq!(work.notice_mails, 1);
    let mail = test.mails_to("anna@example.org", PASSKEY_ADDED, 1);
    assert!(mail[0]
        .text
        .contains("der Passkey „Hintertür“ als zweiter Schritt bei der Anmeldung hinzugefügt"));
    test.drop().await;
}

/// Anyone can make an account, so its notices must be bounded by more than the passkey steps of
/// whoever changes them: an account gets at most one notice mail every ten minutes, the first
/// change at once (an added passkey is never held back), the rest of a burst in one mail when
/// due.
#[tokio::test]
async fn a_burst_of_passkey_changes_is_one_notice_now_and_one_when_due() {
    let Some((test, _clock)) = AuthTest::with_stopped_limits().await else {
        return;
    };
    let anna = test.login_by_link("anna@example.org").await;
    test.flood_mail_budget().await;
    for name in ["Eins", "Zwei", "Drei"] {
        register(&test, &anna, &mut authenticator(), name).await;
    }
    let list = test
        .call(Call::get("/api/auth/passkeys/").cookie(&anna))
        .await
        .json();
    for passkey in list["passkeys"].as_array().unwrap() {
        let answer = test
            .call(
                Call::post("/api/auth/passkey_delete/", json!({"id": passkey["id"]})).cookie(&anna),
            )
            .await;
        assert_eq!(answer.status, StatusCode::NO_CONTENT);
    }
    let notices = || -> Vec<backend::auth::mail::Mail> {
        test.mailer
            .mails()
            .into_iter()
            .filter(|mail| {
                mail.to == "anna@example.org"
                    && [PASSKEY_ADDED, PASSKEY_REMOVED, PASSKEYS_CHANGED]
                        .contains(&mail.subject.as_str())
            })
            .collect()
    };
    let first = notices();
    assert_eq!(first.len(), 1, "the rest of the burst waits");
    assert_eq!(first[0].subject, PASSKEY_ADDED);
    assert!(first[0]
        .text
        .contains("der Passkey „Eins“ als zweiter Schritt bei der Anmeldung hinzugefügt"));
    // Not due yet: nothing goes out.
    let early = backend::auth::housekeeping::every_minute(
        &test.db,
        &test.state.auth,
        backend::auth::now_ms(),
    )
    .await
    .unwrap()
    .finished()
    .await;
    assert_eq!(early.notice_mails, 0);
    let rest = test
        .notices_when_due("anna@example.org", PASSKEYS_CHANGED)
        .await;
    for line in [
        "Passkey „Zwei“ hinzugefügt",
        "Passkey „Drei“ hinzugefügt",
        "Passkey „Eins“ entfernt",
        "Passkey „Zwei“ entfernt",
        "Passkey „Drei“ entfernt",
    ] {
        assert!(rest.text.contains(line), "{line}: {}", rest.text);
    }
    assert_eq!(notices().len(), 2);
    test.drop().await;
}

/// The notice of an account's first second factor and that of a block of its codes are not
/// held back by the 10 minutes between two notice mails: either makes the account due at once,
/// and the notices that waited go along. A mail to the recipient that is being sent, or whose
/// failure waits for its retry, holds them back as it holds back any. Other notices still wait
/// for the interval. The rows are written here; what writes them is in `tests/auth_totp.rs`.
#[tokio::test]
async fn a_first_second_factor_and_a_block_do_not_wait_for_the_interval() {
    use backend::auth::mail::{AccountChange, NoticeKind};
    use backend::auth::store::NoticeRetry;
    use backend::auth::NOTICE_INTERVAL_MS;
    let Some(test) = AuthTest::new().await else {
        return;
    };
    let db = &test.db;
    let (_, user, _) = session_of(db, "n@example.org", T0).await;
    let notice = |kind: &'static str, first: bool, at: i64| {
        let user = user.clone();
        async move {
            sqlx::query(
                "INSERT INTO account_notices (user_id, kind, changed_at, first_second_factor) \
                 VALUES ($1, $2::account_notice_kind, $3, $4)",
            )
            .bind(&user)
            .bind(kind)
            .bind(at)
            .bind(first)
            .execute(&db.pool)
            .await
            .unwrap();
        }
    };
    let due = |at: i64| async move { !db.users_with_due_notices(at).await.unwrap().is_empty() };
    let changes = |taken: &backend::auth::store::NoticeMail| -> Vec<(AccountChange, bool)> {
        taken
            .notices
            .iter()
            .map(|notice| (notice.change.clone(), notice.first_second_factor))
            .collect()
    };
    // A notice mail went out at T0.
    notice("TotpRemoved", false, T0).await;
    let taken = db.take_account_notices(&user, T0).await.unwrap().unwrap();
    db.notices_mailed(&taken).await.unwrap();

    // Within the interval a change waits, until the first second factor comes.
    notice("TotpRemoved", false, T0 + MINUTE).await;
    assert!(!due(T0 + MINUTE).await);
    assert_eq!(
        db.take_account_notices(&user, T0 + MINUTE).await.unwrap(),
        None
    );
    let at = T0 + 2 * MINUTE;
    notice("TotpAdded", true, at).await;
    assert!(due(at).await);
    let claimed = db.take_account_notices(&user, at).await.unwrap().unwrap();
    assert_eq!(
        changes(&claimed),
        [
            (AccountChange::TotpRemoved, false),
            (AccountChange::TotpAdded, true)
        ]
    );

    // A block while that mail is being sent waits for it, and for the retry of its failure.
    let at = T0 + 3 * MINUTE - 1;
    notice("TotpBlocked", false, at).await;
    assert!(!due(at).await);
    assert_eq!(db.take_account_notices(&user, at).await.unwrap(), None);
    let failed = db
        .notices_failed(&claimed, NoticeRetry::Later)
        .await
        .unwrap();
    assert_eq!(failed.waiting, 2);
    let retry = claimed.retry_at();
    assert!(retry > at, "{retry}");
    assert!(!due(retry - 1).await);
    assert!(due(retry).await);
    let taken = db
        .take_account_notices(&user, retry)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        changes(&taken),
        [
            (AccountChange::TotpRemoved, false),
            (AccountChange::TotpAdded, true),
            (AccountChange::TotpBlocked, false)
        ]
    );
    db.notices_mailed(&taken).await.unwrap();

    // After that mail, a change waits again; a block does not, and takes it along.
    notice("TotpRemoved", false, retry + MINUTE).await;
    assert!(!due(retry + MINUTE).await);
    notice("TotpBlocked", false, retry + 2 * MINUTE).await;
    assert!(due(retry + 2 * MINUTE).await);
    let taken = db
        .take_account_notices(&user, retry + 2 * MINUTE)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        changes(&taken),
        [
            (AccountChange::TotpRemoved, false),
            (AccountChange::TotpBlocked, false)
        ]
    );
    db.notices_mailed(&taken).await.unwrap();
    // And a passkey or app that is no first factor waits for the whole interval.
    notice("TotpAdded", false, retry + 3 * MINUTE).await;
    let end = retry + 2 * MINUTE + NOTICE_INTERVAL_MS;
    assert!(!due(end - 1).await);
    assert!(due(end).await);
    let rows: Vec<(NoticeKind, bool)> =
        sqlx::query_as("SELECT kind, first_second_factor FROM account_notices ORDER BY id")
            .fetch_all(&db.pool)
            .await
            .unwrap();
    assert_eq!(
        rows,
        [
            (NoticeKind::TotpRemoved, false),
            (NoticeKind::TotpRemoved, false),
            (NoticeKind::TotpAdded, true),
            (NoticeKind::TotpBlocked, false),
            (NoticeKind::TotpRemoved, false),
            (NoticeKind::TotpBlocked, false),
            (NoticeKind::TotpAdded, false),
        ]
    );
    test.drop().await;
}
