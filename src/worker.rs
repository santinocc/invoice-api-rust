//! The background worker: every so often it asks the database for the overdue figures
//! and keeps the latest answer where the rest of the program can read it.

use std::sync::{Arc, RwLock};
use std::time::Duration;

use sqlx::PgPool;
use tokio::time::{MissedTickBehavior, interval};
use tokio_util::sync::CancellationToken;

use crate::store;

/// What the worker knows. Small and `Copy`, so a reader takes a copy and lets go of the lock at once.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub overdue_count: i64,
    pub overdue_total: i64,
}

/// The latest snapshot, shared between the worker (which writes) and the handlers (which read).
#[derive(Default)]
pub struct Stats {
    latest: RwLock<Snapshot>,
}

impl Stats {
    pub fn get(&self) -> Snapshot {
        *self.latest.read().expect("the stats lock was poisoned")
    }

    fn set(&self, snapshot: Snapshot) {
        *self.latest.write().expect("the stats lock was poisoned") = snapshot;
    }
}

/// Refreshes `stats` now and then every `every`, until `stop` is cancelled.
pub async fn run(pool: PgPool, stats: Arc<Stats>, every: Duration, stop: CancellationToken) {
    let mut ticker = interval(every);
    // If a refresh takes longer than `every`, wait a full period after it instead of firing a burst.
    ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = stop.cancelled() => break,
            _ = ticker.tick() => refresh(&pool, &stats).await,
        }
    }
    println!("stats worker: stopped");
}

async fn refresh(pool: &PgPool, stats: &Stats) {
    match store::overdue_totals(pool).await {
        Ok((overdue_count, overdue_total)) => {
            let snapshot = Snapshot {
                overdue_count,
                overdue_total,
            };
            if snapshot != stats.get() {
                println!(
                    "stats worker: {overdue_count} overdue invoices, {overdue_total} in total"
                );
            }
            stats.set(snapshot);
        }
        // Keep the last good snapshot and try again at the next tick.
        Err(error) => eprintln!("stats worker: {error}"),
    }
}
