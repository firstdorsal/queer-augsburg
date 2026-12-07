//! The harness of the login tests: a schema of its own (`db_support`), the server's state with
//! a `RecordingMailer`, and requests through the real router (`router::build`) as the browser
//! makes them, with a client address of the test's choice.

#![allow(dead_code)]

pub mod passkeys;
pub mod second_factor;
pub mod store;

use crate::db_support::TestSchema;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use axum::Router;
use backend::auth::mail::{Mail, Mailer, RecordingMailer};
use backend::auth::rate_limit::StoppedClock;
use backend::auth::{AuthContext, AuthContextBuilder, AuthSettings, Revocation};
use backend::config::RateLimitConfig;
use backend::db::DB;
use backend::state::AppState;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::broadcast::Receiver;
use tower::ServiceExt;

pub use crate::db_support::{settings, UI_ORIGIN};

/// The session cookie's name over HTTPS (`auth::cookie`), which `UI_ORIGIN` is.
pub const COOKIE: &str = "__Host-qa_session";
pub const PEER: &str = "[2001:db8::1]:50000";
/// Long enough for a slow runner; conditions are polled.
pub const DEADLINE: Duration = Duration::from_secs(20);

/// Whether `done` holds within [`DEADLINE`], asked every 20 ms: for what only the database or
/// a task of the server shows (a row a background send marks, a timer's run).
pub async fn eventually<F, Fut>(done: F) -> bool
where
    F: Fn() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let start = Instant::now();
    while start.elapsed() < DEADLINE {
        if done().await {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    false
}

/// The rate limits the tests run with: the config's defaults.
pub fn limits() -> RateLimitConfig {
    RateLimitConfig::default()
}

pub struct AuthTest {
    pub schema: TestSchema,
    pub db: Arc<DB>,
    pub state: AppState,
    pub mailer: Arc<RecordingMailer>,
    /// The mails confirming member data (`AppState::member_mailer`).
    pub member_mails: Arc<RecordingMailer>,
}

impl AuthTest {
    /// `None` without a server, outside CI.
    pub async fn new() -> Option<Self> {
        Self::with(|_| {}).await
    }

    pub async fn with(change: impl FnOnce(&mut AuthSettings)) -> Option<Self> {
        Self::with_context(change, |auth, _| auth).await
    }

    /// The rate limits on a clock that stands still until the test moves it: a limit used up
    /// stays used up however slow the runner is, and the server's mail budget gives nothing
    /// back in between.
    pub async fn with_stopped_limits() -> Option<(Self, StoppedClock)> {
        let clock = StoppedClock::default();
        let stopped = clock.clone();
        let test = Self::with_context(|_| {}, move |auth, _| auth.stopped_limits(stopped)).await?;
        Some((test, clock))
    }

    /// [`Self::with`], and `change_context` sets the test-only settings of the
    /// `AuthContext` (e.g. a shorter `editor_check_interval`) before it is built. It gets the
    /// recording mailer, for a mailer that wraps it.
    pub async fn with_context(
        change: impl FnOnce(&mut AuthSettings),
        change_context: impl FnOnce(AuthContextBuilder, Arc<dyn Mailer>) -> AuthContextBuilder,
    ) -> Option<Self> {
        Self::with_connections(4, change, change_context).await
    }

    /// [`Self::with_context`] with a pool of `connections` (4 otherwise), for a test of
    /// requests that run in parallel.
    pub async fn with_connections(
        connections: u32,
        change: impl FnOnce(&mut AuthSettings),
        change_context: impl FnOnce(AuthContextBuilder, Arc<dyn Mailer>) -> AuthContextBuilder,
    ) -> Option<Self> {
        let schema = TestSchema::new().await?;
        let db = Arc::new(schema.migrated(connections).await);
        let mut settings = settings();
        change(&mut settings);
        let mailer = Arc::new(RecordingMailer::default());
        let builder = AuthContext::builder(settings, mailer.clone());
        let auth = change_context(builder, mailer.clone()).build().unwrap();
        let member_mails = Arc::new(RecordingMailer::default());
        let state = AppState::new(db.clone(), Arc::new(auth), crate::db_support::smtp_mail())
            .with_member_mailer(member_mails.clone());
        Some(Self {
            schema,
            db,
            state,
            mailer,
            member_mails,
        })
    }

    /// A test whose mails to the addresses in `fates` hang or fail ([`ScriptedMailer`], which
    /// takes further fates later); the others reach the recording mailer.
    pub async fn with_mail_fates(
        fates: &[(&str, MailFate)],
    ) -> Option<(Self, Arc<ScriptedMailer>)> {
        let mut scripted = None;
        let test = Self::with_context(
            |_| {},
            |auth, recording| {
                let mailer = Arc::new(ScriptedMailer {
                    inner: recording,
                    fates: Mutex::new(
                        fates
                            .iter()
                            .map(|(to, fate)| (to.to_string(), *fate))
                            .collect(),
                    ),
                    tries: Mutex::default(),
                });
                scripted = Some(mailer.clone());
                auth.mailer(mailer)
            },
        )
        .await?;
        Some((test, scripted.unwrap()))
    }

    pub fn router(&self) -> Router {
        backend::router::build(self.state.clone())
    }

    pub async fn call(&self, request: Call) -> Answer {
        request.send(self.router()).await
    }

    /// Every mail the server handed to its mailer so far, which must be `count`. A request
    /// hands its mails over before it answers, the housekeeping before its run returns.
    pub fn mails(&self, count: usize) -> Vec<Mail> {
        let mails = self.mailer.mails();
        assert_eq!(mails.len(), count, "{mails:#?}");
        mails
    }

    /// The link mails so far.
    pub fn link_mails(&self) -> Vec<Mail> {
        self.mailer
            .mails()
            .into_iter()
            .filter(|mail| mail.subject == "Dein Anmeldelink für Queer Augsburg")
            .collect()
    }

    /// The token of the last link mail, which must be number `count` (1-based). Other mails
    /// (the account notices) may come in between.
    pub fn link_token(&self, count: usize) -> String {
        let links = self.link_mails();
        assert_eq!(links.len(), count, "link mails");
        token_in(&links[count - 1].text)
    }

    /// A login email that only this test has: `name` and the test's schema. The lock of an
    /// address (`magic_link:<address>`) is one per database, not per schema, so tests that
    /// log the same address in at the same moment wait for each other. A test that takes a
    /// waiting statement to have reached the lock the test holds it at needs an address
    /// nobody else locks.
    pub fn own_address(&self, name: &str) -> String {
        format!("{name}.{}@example.org", self.schema.name)
    }

    /// The row of the cookie's session, whatever it is worth as a login: its id.
    pub async fn session_id(&self, cookie: &str) -> i64 {
        let hash = backend::auth::tokens::parse_token(cookie).unwrap();
        sqlx::query_scalar("SELECT id FROM sessions WHERE token_hash = $1")
            .bind(&hash[..])
            .fetch_one(&self.db.pool)
            .await
            .unwrap()
    }

    /// The id the API has for the cookie's session (`public_id`), whatever the session is
    /// worth as a login.
    pub async fn session_public_id(&self, cookie: &str) -> String {
        let hash = backend::auth::tokens::parse_token(cookie).unwrap();
        sqlx::query_scalar("SELECT public_id::text FROM sessions WHERE token_hash = $1")
            .bind(&hash[..])
            .fetch_one(&self.db.pool)
            .await
            .unwrap()
    }

    /// The session of the cookie as `GET /api/auth/session/` answers it; `None` if the
    /// cookie's session is no login (401 `no_session`).
    pub async fn session(&self, cookie: &str) -> Option<serde_json::Value> {
        let answer = self
            .call(Call::get("/api/auth/session/").cookie(cookie))
            .await;
        match answer.status {
            StatusCode::OK => Some(answer.json()),
            StatusCode::UNAUTHORIZED => {
                assert_eq!(answer.code(), "no_session");
                None
            }
            other => panic!("{other}: {}", answer.text()),
        }
    }

    /// A link mailed to `email`, as the member asks for it: its token.
    pub async fn link_for(&self, email: &str) -> String {
        let sent = self.link_mails().len();
        let answer = self
            .call(Call::post(
                "/api/auth/magic_link_request/",
                serde_json::json!({"email": email, "redirect_to": null}),
            ))
            .await;
        assert_eq!(answer.status, StatusCode::ACCEPTED, "{}", answer.text());
        let token = self.link_token(sent + 1);
        // Out of the way of the per-address cooldown and hourly cap for the next link.
        self.execute("UPDATE magic_link_tokens SET created_at = created_at - 7200000")
            .await;
        token
    }

    /// A session as a mailed link alone makes it: request, open, use. The account needs no
    /// second factor, or this fails ([`second_factor`] has the login of one that does).
    /// Returns the cookie's value.
    pub async fn login_by_link(&self, email: &str) -> String {
        let token = self.link_for(email).await;
        let answer = self
            .call(Call::post(
                "/api/auth/magic_link_verify/",
                serde_json::json!({"token": token}),
            ))
            .await;
        assert_eq!(
            answer.status,
            StatusCode::OK,
            "the link alone logs {email} in: {}",
            answer.text()
        );
        answer.session_cookie().unwrap()
    }

    /// What a stranger can do to the server's mail budget: link requests to made-up
    /// addresses `flood<i>@example.net`, each from an IPv6 site of its own so that no
    /// per-client limit stops them. For a test [`Self::with_stopped_limits`]: the budget gives
    /// nothing back meanwhile, so exactly its minute's worth is mailed.
    pub async fn flood_mail_budget(&self) {
        use backend::auth::rate_limit::{MailBudget, MailTo};
        let limits = self.state.auth.limits();
        let held_back_before = limits.held_back();
        let requests = limits_mails_per_minute() + 10;
        for i in 0..requests {
            let answer = self
                .call(
                    Call::post(
                        "/api/auth/magic_link_request/",
                        serde_json::json!({"email": format!("flood{i}@example.net"), "redirect_to": null}),
                    )
                    .peer(&format!("[2001:db8:{:x}::1]:1", 0xf000 + i)),
                )
                .await;
            assert_eq!(answer.status, StatusCode::ACCEPTED, "{i}");
        }
        // What the budget let through: the requests it did not hold back.
        let sent = requests - (limits.held_back() - held_back_before) as usize;
        assert!(sent < requests, "the flood used up the budget");
        let flood = |mail: &Mail| mail.to.starts_with("flood") && mail.to.ends_with("@example.net");
        assert_eq!(
            self.mailer
                .mails()
                .iter()
                .filter(|mail| flood(mail))
                .count(),
            sent
        );
        assert!(
            matches!(
                limits.take_mail(MailTo::NoAccount),
                MailBudget::HeldBack { .. }
            ),
            "the budget is used up (and a stopped clock gives nothing back)"
        );
    }

    /// The mails to `to` with `subject` so far, which must be `count`.
    pub fn mails_to(&self, to: &str, subject: &str, count: usize) -> Vec<Mail> {
        let mails: Vec<Mail> = self
            .mailer
            .mails()
            .into_iter()
            .filter(|mail| mail.to == to && mail.subject == subject)
            .collect();
        assert_eq!(mails.len(), count, "mails to {to}: {subject}");
        mails
    }

    /// Waits until no account notice is claimed by a send: the sends the requests started in
    /// the background have ended and marked their notices.
    pub async fn notice_sends_ended(&self) {
        assert!(
            eventually(|| async {
                let claimed: i64 = self
                    .scalar(
                        "SELECT count(*) FROM account_notices WHERE claimed_at IS NOT NULL \
                         AND mailed_at IS NULL",
                    )
                    .await;
                claimed == 0
            })
            .await,
            "a notice send never ended"
        );
    }

    /// Runs the minute's housekeeping as it runs once the account's notice interval is over,
    /// and returns the one notice mail with `subject` to `to` it sent. A notice mail is marked
    /// as mailed only after it was sent, so this first waits for the sends of the requests:
    /// jumping the clock past an unfinished send would take its notices over.
    pub async fn notices_when_due(&self, to: &str, subject: &str) -> Mail {
        use backend::auth::{housekeeping, now_ms, NOTICE_INTERVAL_MS};
        self.notice_sends_ended().await;
        let due = now_ms() + NOTICE_INTERVAL_MS + 1000;
        let before = self.count_to(to, subject);
        let work = housekeeping::every_minute(&self.db, &self.state.auth, due)
            .await
            .unwrap()
            .finished()
            .await;
        assert_eq!(work.notice_mails, 1);
        self.mails_to(to, subject, before + 1)[before].clone()
    }

    /// How many mails to `to` with `subject` were handed over so far.
    pub fn count_to(&self, to: &str, subject: &str) -> usize {
        self.mailer
            .mails()
            .iter()
            .filter(|mail| mail.to == to && mail.subject == subject)
            .count()
    }

    /// Every capability for the account of `email` (folded), as the owner gives them by SQL.
    pub async fn grant_every_capability(&self, email: &str) {
        sqlx::query(
            "UPDATE users SET capabilities = enum_range(NULL::user_capability) WHERE email = $1",
        )
        .bind(email)
        .execute(&self.db.pool)
        .await
        .unwrap();
    }

    pub async fn scalar<T>(&self, sql: &str) -> T
    where
        T: for<'r> sqlx::Decode<'r, sqlx::Postgres> + sqlx::Type<sqlx::Postgres> + Send + Unpin,
    {
        sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_string()))
            .fetch_one(&self.db.pool)
            .await
            .unwrap()
    }

    pub async fn execute(&self, sql: &str) {
        sqlx::query(sqlx::AssertSqlSafe(sql.to_string()))
            .execute(&self.db.pool)
            .await
            .unwrap();
    }

    pub async fn drop(self) {
        let Self {
            schema, db, state, ..
        } = self;
        drop(state);
        db.pool.close().await;
        schema.drop().await;
    }
}

/// The subjects of the account notices.
pub const PASSKEY_ADDED: &str = "Neuer Passkey für dein Konto bei Queer Augsburg";
pub const PASSKEY_REMOVED: &str = "Passkey von deinem Konto bei Queer Augsburg entfernt";
pub const PASSKEYS_CHANGED: &str = "Passkeys deines Kontos bei Queer Augsburg geändert";

/// The server's link mails per minute, as the tests' limits have them.
pub fn limits_mails_per_minute() -> usize {
    limits().mails_per_minute.get() as usize
}

/// What [`ScriptedMailer`] does with the mails to an address.
#[derive(Debug, Clone, Copy)]
pub enum MailFate {
    /// The send does not end while the test runs: a mail server that took the connection and
    /// went silent, a transport timeout longer than the test.
    Hang,
    /// The send fails with this message.
    Fail(&'static str),
    /// The next this many sends fail with this message, the ones after go out.
    FailTimes(usize, &'static str),
    /// The send runs out of the mail transport's time (`utils::MailTimedOut`).
    TimeOut,
}

/// Hangs or fails the mails to the addresses it has a [`MailFate`] for and hands every other
/// mail to `inner`; counts the tries per address.
pub struct ScriptedMailer {
    inner: Arc<dyn Mailer>,
    fates: Mutex<HashMap<String, MailFate>>,
    tries: Mutex<HashMap<String, usize>>,
}

impl ScriptedMailer {
    /// The sends to `to` so far, the ones that hung or failed included.
    pub fn tries(&self, to: &str) -> usize {
        self.tries.lock().unwrap().get(to).copied().unwrap_or(0)
    }

    /// The mails to `to` from now on meet `fate`.
    pub fn set_fate(&self, to: &str, fate: MailFate) {
        self.fates.lock().unwrap().insert(to.to_string(), fate);
    }

    /// The mails to `to` from now on go out.
    pub fn clear_fate(&self, to: &str) {
        self.fates.lock().unwrap().remove(to);
    }
}

impl Mailer for ScriptedMailer {
    fn send(&self, mail: Mail) -> futures_util::future::BoxFuture<'static, anyhow::Result<()>> {
        *self
            .tries
            .lock()
            .unwrap()
            .entry(mail.to.clone())
            .or_default() += 1;
        let fate = {
            let mut fates = self.fates.lock().unwrap();
            let fate = fates.get(&mail.to).copied();
            if let Some(MailFate::FailTimes(times, message)) = fate {
                if times > 1 {
                    fates.insert(mail.to.clone(), MailFate::FailTimes(times - 1, message));
                } else {
                    fates.remove(&mail.to);
                }
            }
            fate
        };
        match fate {
            None => self.inner.send(mail),
            Some(MailFate::Hang) => Box::pin(std::future::pending()),
            Some(MailFate::Fail(message) | MailFate::FailTimes(_, message)) => {
                Box::pin(async move { Err(anyhow::anyhow!(message)) })
            }
            Some(MailFate::TimeOut) => Box::pin(async {
                Err(backend::utils::MailTimedOut(Duration::from_secs(30)).into())
            }),
        }
    }
}

/// Sends `call(i)` until the first 429, at most `allowed + 5` times. The limits run on the
/// wall clock (a slow runner earns a refill now and then), so the exact counts are checked in
/// `auth::rate_limit`'s tests with a fake clock; here: at least `allowed` pass, then 429 with
/// `Retry-After`. Returns how many passed.
pub async fn until_limited(test: &AuthTest, allowed: usize, call: impl Fn(usize) -> Call) -> usize {
    for i in 0..allowed + 5 {
        let answer = test.call(call(i)).await;
        if answer.status == StatusCode::TOO_MANY_REQUESTS {
            assert_eq!(answer.code(), "rate_limited");
            let wait: u64 = answer.headers["retry-after"]
                .to_str()
                .unwrap()
                .parse()
                .unwrap();
            assert!(wait >= 1, "{wait}");
            assert!(i >= allowed, "limited after {i} of {allowed}");
            return i;
        }
        assert!(
            answer.status.is_success()
                || answer.status == StatusCode::GONE
                || answer.status == StatusCode::BAD_REQUEST,
            "{}: {}",
            answer.status,
            answer.text()
        );
    }
    panic!("never limited");
}

/// Of two calls right after a 429, at least one is limited too (a refill can let one pass).
pub async fn still_limited(test: &AuthTest, call: impl Fn() -> Call) {
    let first = test.call(call()).await.status;
    let second = test.call(call()).await.status;
    assert!(
        first == StatusCode::TOO_MANY_REQUESTS || second == StatusCode::TOO_MANY_REQUESTS,
        "{first} {second}"
    );
}

/// What the running server was told to end since the last look.
pub fn told(revocations: &mut Receiver<Revocation>) -> Vec<Revocation> {
    let mut told = Vec::new();
    while let Ok(revocation) = revocations.try_recv() {
        told.push(revocation);
    }
    told
}

/// A request on the test's router, as a task of its own.
pub fn sent(test: &AuthTest, call: Call) -> tokio::task::JoinHandle<Answer> {
    tokio::spawn(call.send(test.router()))
}

/// A transaction of the test that holds the one row `sql` selects, until it is committed.
pub async fn holding(test: &AuthTest, sql: &str) -> sqlx::Transaction<'static, sqlx::Postgres> {
    let mut holder = test.db.pool.begin().await.unwrap();
    let held = sqlx::query(sqlx::AssertSqlSafe(format!("{sql} FOR UPDATE")))
        .fetch_all(&mut *holder)
        .await
        .unwrap();
    assert_eq!(held.len(), 1, "{sql}");
    holder
}

/// Whether the row of the cookie's session is revoked.
pub async fn revoked(test: &AuthTest, cookie: &str) -> bool {
    let hash = backend::auth::tokens::parse_token(cookie).unwrap();
    sqlx::query_scalar("SELECT revoked_at IS NOT NULL FROM sessions WHERE token_hash = $1")
        .bind(&hash[..])
        .fetch_one(&test.db.pool)
        .await
        .unwrap()
}

/// `POST /api/auth/session_revoke/` for `id`, with the cookie.
pub fn revoke_call(cookie: &str, id: &str) -> Call {
    Call::post("/api/auth/session_revoke/", serde_json::json!({"id": id})).cookie(cookie)
}

/// The link of a mail's text, its token.
pub fn token_in(text: &str) -> String {
    let start = text.find("#token=").expect("a link") + "#token=".len();
    text[start..start + 43].to_string()
}

/// One request: a POST carries the website's `Origin` unless told otherwise.
pub struct Call {
    method: Method,
    path: String,
    body: Option<serde_json::Value>,
    raw_body: Option<String>,
    headers: HeaderMap,
    origin: Option<String>,
    peer: SocketAddr,
}

impl Call {
    pub fn get(path: &str) -> Self {
        Self::new(Method::GET, path, None)
    }

    pub fn post(path: &str, body: serde_json::Value) -> Self {
        Self::new(Method::POST, path, Some(body))
    }

    /// A CORS preflight: no body, and no `Origin` unless told.
    pub fn options(path: &str) -> Self {
        Self::new(Method::OPTIONS, path, None)
    }

    fn new(method: Method, path: &str, body: Option<serde_json::Value>) -> Self {
        let origin = (method == Method::POST).then(|| UI_ORIGIN.to_string());
        Self {
            method,
            path: path.to_string(),
            body,
            raw_body: None,
            headers: HeaderMap::new(),
            origin,
            peer: PEER.parse().unwrap(),
        }
    }

    pub fn cookie(mut self, value: &str) -> Self {
        self.headers
            .append(header::COOKIE, format!("{COOKIE}={value}").parse().unwrap());
        self
    }

    pub fn header(mut self, name: &'static str, value: &str) -> Self {
        self.headers.append(name, value.parse().unwrap());
        self
    }

    /// [`Self::header`] with a value of any bytes a header can carry, also ones that are no
    /// visible ASCII.
    pub fn header_bytes(mut self, name: &'static str, value: &[u8]) -> Self {
        let value = axum::http::HeaderValue::from_bytes(value).unwrap();
        self.headers.append(name, value);
        self
    }

    pub fn origin(mut self, origin: Option<&str>) -> Self {
        self.origin = origin.map(str::to_string);
        self
    }

    pub fn peer(mut self, peer: &str) -> Self {
        self.peer = peer.parse().unwrap();
        self
    }

    pub fn raw_body(mut self, body: &str) -> Self {
        self.raw_body = Some(body.to_string());
        self
    }

    pub async fn send(self, router: Router) -> Answer {
        let mut request = Request::builder().method(self.method).uri(&self.path);
        for (name, value) in &self.headers {
            request = request.header(name, value);
        }
        if let Some(origin) = &self.origin {
            request = request.header(header::ORIGIN, origin);
        }
        let body = match (self.raw_body, self.body) {
            (Some(raw), _) => Some(Body::from(raw)),
            (None, Some(json)) => Some(Body::from(json.to_string())),
            (None, None) => None,
        };
        // A body is JSON unless the call set a content type of its own.
        if body.is_some() && !self.headers.contains_key(header::CONTENT_TYPE) {
            request = request.header(header::CONTENT_TYPE, "application/json");
        }
        let body = body.unwrap_or_else(Body::empty);
        let mut request = request.body(body).unwrap();
        request.extensions_mut().insert(ConnectInfo(self.peer));
        let response = router.oneshot(request).await.unwrap();
        let status = response.status();
        let headers = response.headers().clone();
        let body = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap()
            .to_vec();
        Answer {
            status,
            headers,
            body,
        }
    }
}

#[derive(Debug)]
pub struct Answer {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
}

impl Answer {
    pub fn text(&self) -> String {
        String::from_utf8(self.body.clone()).unwrap()
    }

    pub fn json(&self) -> serde_json::Value {
        serde_json::from_slice(&self.body)
            .unwrap_or_else(|_| panic!("not JSON ({}): {}", self.status, self.text()))
    }

    /// The `code` of an error body.
    pub fn code(&self) -> String {
        self.json()["code"].as_str().unwrap().to_string()
    }

    pub fn set_cookies(&self) -> Vec<String> {
        self.headers
            .get_all(header::SET_COOKIE)
            .iter()
            .map(|value| value.to_str().unwrap().to_string())
            .collect()
    }

    /// The value a `Set-Cookie` gives the session cookie, `""` for a removal.
    pub fn session_cookie(&self) -> Option<String> {
        self.set_cookies().iter().find_map(|cookie| {
            cookie
                .strip_prefix(&format!("{COOKIE}="))
                .map(|rest| rest.split(';').next().unwrap().to_string())
        })
    }

    /// Whether the answer removes the cookie.
    pub fn clears_cookie(&self) -> bool {
        self.set_cookies().iter().any(|cookie| {
            cookie.starts_with(&format!("{COOKIE}=;")) && cookie.contains("Max-Age=0")
        })
    }
}
