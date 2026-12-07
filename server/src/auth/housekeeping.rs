//! The login's work on a timer. Every minute ([`HOUSEKEEPING_INTERVAL`]): expired ceremonies
//! go, account notices that waited go out, and the rate limits forget clients with a full
//! allowance again (a scan from many addresses leaves them for a minute at most). Every hour
//! ([`PURGE_INTERVAL`]): ended sessions, old links, old notices and Authenticator-Apps whose
//! setup no code confirmed in time go. Rows become due with time alone, so a timer is the only
//! way to see them due.
//!
//! A minute's run waits for the database only. Each notice mail goes out in a task of its own
//! and may take up to the mail transport's timeout (`mail.timeoutSeconds`): awaited in the run,
//! a slow mail server would hold up the next ceremony purge, which the privacy notice promises
//! within a minute of expiry, and every other account's notice. Runs do not pile up behind a
//! slow send: its claim keeps the recipient out of the due ones until the send has ended.

use super::store::Purged;
use super::{notices, now_ms, AuthContext, HOUSEKEEPING_INTERVAL, PURGE_INTERVAL};
use crate::db::DB;
use std::sync::Arc;
use std::time::Duration;
use tokio::task::JoinHandle;
use tokio::time::MissedTickBehavior;

/// What a minute's run did, once its notice mails ended ([`MinuteRun::finished`]).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct MinuteWork {
    pub ceremonies: u64,
    pub notice_mails: u64,
}

/// What a minute's run did when it returned: the ceremonies are purged, the notice mails it
/// started run on in their own tasks.
#[derive(Debug)]
pub struct MinuteRun {
    pub ceremonies: u64,
    /// Each resolves to whether its mail went out. Dropped, the sends go on.
    pub notice_sends: Vec<JoinHandle<bool>>,
}

impl MinuteRun {
    /// Waits for the run's notice mails, each of which ends within the mail transport's
    /// timeout.
    pub async fn finished(self) -> MinuteWork {
        let mut notice_mails = 0;
        for send in self.notice_sends {
            match send.await {
                Ok(sent) => notice_mails += u64::from(sent),
                Err(e) => eprintln!("auth: account notice task failed: {e}"),
            }
        }
        MinuteWork {
            ceremonies: self.ceremonies,
            notice_mails,
        }
    }
}

/// Forgets the rate limits' clients with a full allowance, purges the expired ceremonies,
/// then claims the due account notices and starts their mails
/// (`notices::start_due_notices`); returns without waiting for the mails.
pub async fn every_minute(
    db: &Arc<DB>,
    auth: &Arc<AuthContext>,
    now: i64,
) -> anyhow::Result<MinuteRun> {
    auth.limits().retain_recent();
    let ceremonies = db.purge_ceremonies(now).await?;
    let notice_sends = notices::start_due_notices(db, auth, now).await?;
    Ok(MinuteRun {
        ceremonies,
        notice_sends,
    })
}

pub async fn every_hour(db: &DB, now: i64) -> anyhow::Result<Purged> {
    db.purge_auth(now).await
}

/// When the housekeeping runs, and the clock its runs read: [`Schedule::server`] for the
/// server, shorter ones for a test (so a timer dropped or slowed down fails a test).
#[derive(Clone)]
pub struct Schedule {
    /// Between two runs of [`every_minute`].
    pub minute: Duration,
    /// Between two runs of [`every_hour`].
    pub hour: Duration,
    /// The time a run is for, in ms since the epoch.
    pub now: Arc<dyn Fn() -> i64 + Send + Sync>,
}

impl Schedule {
    /// [`HOUSEKEEPING_INTERVAL`], [`PURGE_INTERVAL`], the wall clock.
    pub fn server() -> Self {
        Self {
            minute: HOUSEKEEPING_INTERVAL,
            hour: PURGE_INTERVAL,
            now: Arc::new(now_ms),
        }
    }
}

/// Runs both for as long as the server runs ([`Schedule::server`]).
pub fn spawn(db: Arc<DB>, auth: Arc<AuthContext>) -> [JoinHandle<()>; 2] {
    spawn_with(db, auth, Schedule::server())
}

/// Runs [`every_minute`] every `schedule.minute` and [`every_hour`] every `schedule.hour`,
/// each first at once. The tasks run until aborted (dropping a handle does not stop them, and
/// aborting one does not stop the notice mails it started). A run that took longer than its
/// interval is followed by the next one a whole interval later, not by a burst of the missed
/// ones.
pub fn spawn_with(db: Arc<DB>, auth: Arc<AuthContext>, schedule: Schedule) -> [JoinHandle<()>; 2] {
    let (minute_db, minute_auth, minute_now) = (db.clone(), auth.clone(), schedule.now.clone());
    let minute = tokio::spawn(async move {
        let mut interval = tokio::time::interval(schedule.minute);
        interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            interval.tick().await;
            // The notice mails go on in their own tasks.
            if let Err(e) = every_minute(&minute_db, &minute_auth, minute_now()).await {
                eprintln!("auth: housekeeping failed: {e:#}");
            }
        }
    });
    let hour_now = schedule.now;
    let hour = tokio::spawn(async move {
        let mut interval = tokio::time::interval(schedule.hour);
        interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            interval.tick().await;
            match every_hour(&db, hour_now()).await {
                Ok(purged) => println!(
                    "auth: purged {} sessions, {} links, {} account notices, {} unconfirmed \
                     Authenticator-Apps",
                    purged.sessions,
                    purged.magic_links,
                    purged.notices,
                    purged.pending_authenticator_apps
                ),
                Err(e) => eprintln!("auth: purge failed: {e:#}"),
            }
        }
    });
    [minute, hour]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The intervals the server runs with: a minute's run every minute, the purge every hour,
    /// on the wall clock.
    #[test]
    fn the_server_runs_its_housekeeping_every_minute_and_every_hour() {
        let schedule = Schedule::server();
        assert_eq!(schedule.minute, Duration::from_secs(60));
        assert_eq!(schedule.hour, Duration::from_secs(3600));
        let (before, now, after) = (now_ms(), (schedule.now)(), now_ms());
        assert!((before..=after).contains(&now));
    }
}
