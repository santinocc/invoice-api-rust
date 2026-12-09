use std::env;
use std::sync::Arc;
use std::time::Duration;

use invoice_api_rust::auth::Tokens;
use invoice_api_rust::cache::{self, Cache};
use invoice_api_rust::grpc::{self, InvoiceGrpc};
use invoice_api_rust::http::{AppState, app, serve};
use invoice_api_rust::limiter::{self, RateLimiter};
use invoice_api_rust::observe;
use invoice_api_rust::telemetry;
use invoice_api_rust::worker::{self, Events, Stats};
use sqlx::postgres::PgPoolOptions;
use tokio::signal::{self, unix::SignalKind};
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;

/// Completes when the process is asked to stop: Ctrl-C, or SIGTERM (what Docker and Kubernetes send).
async fn shutdown_signal() {
    let ctrl_c = async {
        signal::ctrl_c().await.expect("could not listen for Ctrl-C");
    };
    let terminate = async {
        signal::unix::signal(SignalKind::terminate())
            .expect("could not listen for SIGTERM")
            .recv()
            .await;
    };
    tokio::select! {
        _ = ctrl_c => {}
        _ = terminate => {}
    }
    tracing::info!("shutting down: finishing the requests in flight");
}

#[tokio::main]
async fn main() {
    let format = telemetry::log_format_from(env::var("LOG_FORMAT").ok().as_deref())
        .unwrap_or_else(|message| panic!("{message}"));
    let endpoint = telemetry::endpoint_from(env::var("OTLP_ENDPOINT").ok().as_deref())
        .unwrap_or_else(|message| panic!("{message}"));
    let ratio = telemetry::trace_ratio_from(env::var("TRACE_SAMPLE_RATIO").ok().as_deref())
        .unwrap_or_else(|message| panic!("{message}"));
    let traces = endpoint.map(|endpoint| telemetry::TraceExport { endpoint, ratio });
    let tracer_provider =
        telemetry::init_telemetry(format, traces).unwrap_or_else(|message| panic!("{message}"));
    let metrics = observe::install_metrics().unwrap_or_else(|message| panic!("{message}"));
    let every = worker::interval_from(env::var("STATS_INTERVAL_SECS").ok().as_deref())
        .unwrap_or_else(|message| panic!("{message}"));
    let tokens = Tokens::from_env(env::var("JWT_SECRET").ok().as_deref())
        .unwrap_or_else(|message| panic!("{message}"));
    let cache = cache::enabled_from(env::var("CACHE_ENABLED").ok().as_deref())
        .unwrap_or_else(|message| panic!("{message}"))
        .then(|| {
            let url =
                env::var("REDIS_URL").expect("REDIS_URL must be set when CACHE_ENABLED is true");
            Cache::new(&url, Duration::from_secs(60), Duration::from_millis(50))
                .expect("REDIS_URL is not a valid Redis address")
        });
    let limiter = limiter::limit_from(env::var("RATE_LIMIT_PER_MINUTE").ok().as_deref())
        .unwrap_or_else(|message| panic!("{message}"))
        .map(|limit| {
            let url = env::var("REDIS_URL")
                .expect("REDIS_URL must be set when RATE_LIMIT_PER_MINUTE is set");
            RateLimiter::new(
                &url,
                limit,
                Duration::from_secs(60),
                Duration::from_millis(50),
            )
            .expect("REDIS_URL is not a valid Redis address")
        });
    tracing::info!(
        auth = tokens.is_some(),
        cache = cache.is_some(),
        rate_limit = limiter.is_some(),
        traces = tracer_provider.is_some(),
        "features"
    );
    if tokens.is_none() {
        tracing::warn!("auth is OFF (JWT_SECRET is not set): every route is open");
    }
    let database_url = env::var("DATABASE_URL").expect("DATABASE_URL must be set");
    let max_connections: u32 = env::var("DB_MAX_CONNECTIONS")
        .ok()
        .and_then(|value| value.parse().ok())
        .filter(|&n| n > 0)
        .unwrap_or(10);
    let pool = PgPoolOptions::new()
        .max_connections(max_connections)
        .connect(&database_url)
        .await
        .expect("could not connect to PostgreSQL");
    sqlx::migrate!()
        .run(&pool)
        .await
        .expect("could not run the migrations");

    let port = env::var("PORT").unwrap_or_else(|_| String::from("8080"));
    let address = format!("0.0.0.0:{port}");
    let listener = tokio::net::TcpListener::bind(&address)
        .await
        .expect("could not bind the port");
    tracing::info!(%address, "listening");

    let grpc_port = env::var("GRPC_PORT").unwrap_or_else(|_| String::from("50051"));
    let grpc_address = format!("0.0.0.0:{grpc_port}");
    let grpc_listener = tokio::net::TcpListener::bind(&grpc_address)
        .await
        .expect("could not bind the gRPC port");
    tracing::info!(address = %grpc_address, "gRPC listening");

    let metrics_port = env::var("METRICS_PORT").unwrap_or_else(|_| String::from("9100"));
    let metrics_address = format!("0.0.0.0:{metrics_port}");
    let metrics_listener = tokio::net::TcpListener::bind(&metrics_address)
        .await
        .expect("could not bind the metrics port");
    tracing::info!(address = %metrics_address, "metrics listening");
    tokio::spawn(observe::upkeep(metrics.clone()));

    let stats = Arc::new(Stats::default());
    let (events, receiver) = Events::channel(stats.clone(), 1024);
    // The worker has its own token: it is cancelled only after the server has stopped.
    let stop_worker = CancellationToken::new();
    let mut worker = tokio::spawn(worker::run(
        pool.clone(),
        stats.clone(),
        receiver,
        every,
        stop_worker.clone(),
    ));

    // The two servers share one token: when the signal comes, or when either of them
    // ends on its own, the other one is told to stop too.
    let stop_servers = CancellationToken::new();
    tokio::spawn({
        let stop = stop_servers.clone();
        async move {
            shutdown_signal().await;
            stop.cancel();
        }
    });
    let http = async {
        let result = serve(
            listener,
            app(AppState {
                pool: pool.clone(),
                events,
                stats,
                tokens: tokens.clone(),
                cache,
                limiter,
            }),
            stop_servers.clone().cancelled_owned(),
        )
        .await;
        stop_servers.cancel();
        result
    };
    let grpc = async {
        let result = grpc::serve(
            grpc_listener,
            InvoiceGrpc::new(pool.clone()),
            tokens.clone(),
            stop_servers.clone().cancelled_owned(),
        )
        .await;
        stop_servers.cancel();
        result
    };
    let metrics_server = async {
        let result = serve(
            metrics_listener,
            observe::metrics_app(metrics, pool.clone()),
            stop_servers.clone().cancelled_owned(),
        )
        .await;
        stop_servers.cancel();
        result
    };

    let (served, grpc_served, metrics_served) = tokio::join!(http, grpc, metrics_server);
    // Both servers are done, so no request can send another event. Now the worker may finish.
    stop_worker.cancel();
    match timeout(Duration::from_secs(5), &mut worker).await {
        Ok(joined) => joined.expect("the stats worker panicked"),
        Err(_) => {
            tracing::error!("the stats worker did not stop within 5 seconds: giving up on it");
            worker.abort();
        }
    }
    pool.close().await;
    served.expect("server error");
    grpc_served.expect("gRPC server error");
    metrics_served.expect("metrics server error");
    // Send the traces still waiting in the queue before the program ends.
    if let Some(provider) = tracer_provider
        && let Err(error) = provider.shutdown()
    {
        tracing::warn!(%error, "could not send the last traces");
    }
    tracing::info!("stopped");
}
