use std::sync::Arc;
use std::time::Duration;

use invoice_api_rust::invoice::{Invoice, LineItem, TaxRate, calculate_totals};
use invoice_api_rust::store::create_invoice;
use invoice_api_rust::worker::{Events, Snapshot, Stats, run};
use sqlx::PgPool;
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout};
use tokio_util::sync::CancellationToken;

/// An invoice of 150 + 10% tax = 165, due on `due_date`.
async fn save(pool: &PgPool, due_date: &str) {
    let invoice = Invoice {
        vendor: String::from("Acme"),
        issue_date: String::from("2019-12-01"),
        due_date: String::from(due_date),
        items: vec![LineItem {
            tax_rate: TaxRate::Standard,
            description: String::from("pens"),
            quantity: 1,
            unit_price: 150,
        }],
    };
    let totals = calculate_totals(&invoice.items);
    create_invoice(pool, &invoice, &totals).await.unwrap();
}

/// Starts the worker with a short period. Returns what the test needs to watch and stop it.
fn start(
    pool: &PgPool,
    every: Duration,
) -> (Arc<Stats>, Events, CancellationToken, JoinHandle<()>) {
    let stats = Arc::new(Stats::default());
    let (events, receiver) = Events::channel(stats.clone(), 16);
    let stop = CancellationToken::new();
    let worker = tokio::spawn(run(
        pool.clone(),
        stats.clone(),
        receiver,
        every,
        stop.clone(),
    ));
    (stats, events, stop, worker)
}

async fn wait_for(stats: &Stats, want: Snapshot) {
    let reached = timeout(Duration::from_secs(5), async {
        while stats.get() != want {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    assert!(
        reached.is_ok(),
        "never reached {want:?}, last was {:?}",
        stats.get()
    );
}

async fn stopped_within_a_second(worker: JoinHandle<()>) {
    timeout(Duration::from_secs(1), worker)
        .await
        .expect("the worker did not stop")
        .unwrap();
}

#[sqlx::test]
async fn it_counts_only_the_invoices_past_their_due_date(pool: PgPool) {
    save(&pool, "2020-01-10").await;
    save(&pool, "2020-02-10").await;
    save(&pool, "2999-01-01").await;

    let (stats, _events, stop, worker) = start(&pool, Duration::from_millis(20));

    wait_for(
        &stats,
        Snapshot {
            overdue_count: 2,
            overdue_total: 330,
        },
    )
    .await;
    stop.cancel();
    stopped_within_a_second(worker).await;
}

#[sqlx::test]
async fn it_notices_new_invoices_on_later_ticks(pool: PgPool) {
    let (stats, _events, stop, worker) = start(&pool, Duration::from_millis(20));
    sleep(Duration::from_millis(100)).await; // a few empty ticks first
    assert_eq!(stats.get(), Snapshot::default());

    save(&pool, "2020-01-10").await;

    wait_for(
        &stats,
        Snapshot {
            overdue_count: 1,
            overdue_total: 165,
        },
    )
    .await;
    stop.cancel();
    stopped_within_a_second(worker).await;
}

#[sqlx::test]
async fn it_stops_at_once_even_when_the_next_tick_is_far_away(pool: PgPool) {
    let (_stats, _events, stop, worker) = start(&pool, Duration::from_secs(3600));
    sleep(Duration::from_millis(100)).await; // the first tick has run, the next is an hour away

    stop.cancel();

    stopped_within_a_second(worker).await;
}

#[sqlx::test]
async fn it_counts_the_invoices_created_since_it_started(pool: PgPool) {
    let (stats, events, stop, worker) = start(&pool, Duration::from_secs(3600));

    events.invoice_created();
    events.invoice_created();
    events.invoice_created();

    let reached = timeout(Duration::from_secs(5), async {
        while stats.created_since_start() != 3 {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    assert!(
        reached.is_ok(),
        "counted {} events, wanted 3",
        stats.created_since_start()
    );
    assert_eq!(stats.events_dropped(), 0);
    stop.cancel();
    stopped_within_a_second(worker).await;
}

#[sqlx::test]
async fn it_counts_the_events_still_queued_when_it_is_told_to_stop(pool: PgPool) {
    let stats = Arc::new(Stats::default());
    let (events, receiver) = Events::channel(stats.clone(), 64);
    for _ in 0..50 {
        events.invoice_created();
    }
    // Already told to stop before it even starts: all it can do is take what is queued.
    let stop = CancellationToken::new();
    stop.cancel();

    let worker = tokio::spawn(run(
        pool,
        stats.clone(),
        receiver,
        Duration::from_secs(3600),
        stop,
    ));
    stopped_within_a_second(worker).await;

    assert_eq!(stats.created_since_start(), 50);
    assert_eq!(stats.events_dropped(), 0);
}
