// The server's only unsafe code is the library's allocator. This forbid does not reach into
// the library's macros; tests/no_unsafe.rs scans them, within the limits lib.rs names.
#![forbid(unsafe_code)]

use backend::auth::mail::{LogMailer, Mailer, SmtpMailers};
use backend::auth::{trusted_proxies_log_line, AuthContext, AuthSettings, LEGACY_ROUTES_LOG_LINE};
use backend::capped_allocator::CappedAllocator;
use backend::config::SERVER_CONFIG;
use backend::db::DB;
use backend::document_rooms::Rooms;
use backend::state::AppState;
use backend::utils::SmtpMail;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::signal::unix::{signal, SignalKind};

/// Below `stop_grace_period` in the compose file.
const ROOMS_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(15);

#[global_allocator]
static ALLOCATOR: CappedAllocator = CappedAllocator;

#[tokio::main]
pub async fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    // Reference variables declared with lazy_static because they are initialized on first access
    let _ = &SERVER_CONFIG.db;
    let config = &SERVER_CONFIG;

    let db = DB::connect(&config.db.url).await?;
    db.migrate().await?;

    let settings = AuthSettings::from_config(config);
    // The one SMTP transport of every mail the server sends; the login's mails have
    // connections of their own (`SmtpMailers`).
    let smtp = Arc::new(SmtpMail::new(&config.mail)?);
    let mailer: Arc<dyn Mailer> = if config.dev.enabled && config.dev.log_mail {
        Arc::new(LogMailer)
    } else {
        SmtpMailers::new(smtp.clone()).login
    };
    if config.dev.enabled {
        println!("auth: dev login, mail log and /docs ENABLED (dev.enabled), never in production");
    }
    println!("{}", trusted_proxies_log_line(&settings.trusted_proxies));
    if settings.legacy_routes {
        println!("{LEGACY_ROUTES_LOG_LINE}");
    }
    let auth = AuthContext::builder(settings, mailer).load(&db).await?;

    let db = Arc::new(db);
    let state = AppState::new(db.clone(), Arc::new(auth), smtp);
    let document_rooms = state.document_rooms.clone();
    let auth = state.auth.clone();
    let app = backend::router::build(state);

    let internal_http_addr: SocketAddr = config.http.internal_address.parse().unwrap();

    let listener = tokio::net::TcpListener::bind(&internal_http_addr).await?;
    println!("Listening on http://{}", internal_http_addr);
    if auth.dev_enabled() {
        println!("API docs available at http://{}/docs", internal_http_addr);
    }

    // Expired ceremonies, waiting account notices and the rate limits' full clients every
    // minute; ended sessions, used links and old notices every hour.
    backend::auth::housekeeping::spawn(db, auth);

    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal(document_rooms))
    .await?;

    Ok(())
}

/// `serve` does not wait for upgraded sockets, so the rooms must be done before this returns.
async fn shutdown_signal(document_rooms: Arc<Rooms>) {
    let mut terminate = signal(SignalKind::terminate()).expect("failed to install SIGTERM handler");
    tokio::select! {
        _ = terminate.recv() => {}
        result = tokio::signal::ctrl_c() => result.expect("failed to install CTRL+C handler"),
    }
    document_rooms.shut_down(ROOMS_SHUTDOWN_TIMEOUT).await;
}
