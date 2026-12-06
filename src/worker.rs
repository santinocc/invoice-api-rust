//! The background worker: every so often it asks the database for the overdue figures
//! and keeps the latest answer where the rest of the program can read it.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use sqlx::PgPool;
use tokio::sync::mpsc;
use tokio::time::{MissedTickBehavior, interval};
use tokio_util::sync::CancellationToken;

use crate::store;

/// What the worker knows. Small and `Copy`, so a reader takes a copy and lets go of the lock at once.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub overdue_count: i64,
    pub overdue_total: i64,
}

/// Something that happened in the request path, told to the worker.
#[derive(Debug, PartialEq)]
pub enum Event {
    InvoiceCreated,
}

/// What the worker knows, shared between the worker and the handlers.
/// The overdue figures and the created counter are written by the worker;
/// the dropped counter is written by the handlers (see `Events`).
#[derive(Default)]
pub struct Stats {
    latest: RwLock<Snapshot>,
    created: AtomicU64,
    dropped: AtomicU64,
}

impl Stats {
    /// Invoices created since the server started, as the worker counted them from events.
    pub fn created_since_start(&self) -> u64 {
        self.created.load(Ordering::Relaxed)
    }

    /// Events that never reached the worker because its channel was full or closed.
    pub fn events_dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    fn record(&self, event: Event) {
        match event {
            Event::InvoiceCreated => self.created.fetch_add(1, Ordering::Relaxed),
        };
    }

    pub fn get(&self) -> Snapshot {
        *self.latest.read().expect("the stats lock was poisoned")
    }

    fn set(&self, snapshot: Snapshot) {
        *self.latest.write().expect("the stats lock was poisoned") = snapshot;
    }
}

/// The handlers' end of the channel. Sending never waits: if the worker is behind
/// and the channel is full, the event is dropped and counted instead.
#[derive(Clone)]
pub struct Events {
    sender: mpsc::Sender<Event>,
    stats: Arc<Stats>,
}

impl Events {
    /// A bounded channel for at most `capacity` events waiting for the worker.
    pub fn channel(stats: Arc<Stats>, capacity: usize) -> (Events, mpsc::Receiver<Event>) {
        let (sender, receiver) = mpsc::channel(capacity);
        (Events { sender, stats }, receiver)
    }

    pub fn invoice_created(&self) {
        if self.sender.try_send(Event::InvoiceCreated).is_err() {
            self.stats.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// Refreshes `stats` now and then every `every`, counts the events it is sent,
/// and stops when `stop` is cancelled.
pub async fn run(
    pool: PgPool,
    stats: Arc<Stats>,
    mut events: mpsc::Receiver<Event>,
    every: Duration,
    stop: CancellationToken,
) {
    let mut ticker = interval(every);
    // If a refresh takes longer than `every`, wait a full period after it instead of firing a burst.
    ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = stop.cancelled() => break,
            _ = ticker.tick() => refresh(&pool, &stats).await,
            Some(event) = events.recv() => stats.record(event),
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
