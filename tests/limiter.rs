use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{HeaderMap, Request, StatusCode};
use invoice_api_rust::auth::{Role, Tokens};
use invoice_api_rust::http::{AppState, app};
use invoice_api_rust::limiter::RateLimiter;
use invoice_api_rust::worker::{Events, Stats};
use sqlx::PgPool;
use tower::ServiceExt;

const SECRET: &str = "0123456789abcdef0123456789abcdef";

fn redis_url() -> String {
    std::env::var("REDIS_URL").unwrap_or_else(|_| String::from("redis://127.0.0.1:6380"))
}

/// The counters live in Redis for a window, so every test uses callers nobody used before.
fn unique() -> u32 {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .subsec_nanos();
    nanos
        .wrapping_mul(31)
        .wrapping_add(NEXT.fetch_add(1, Ordering::Relaxed))
}

fn new_ip() -> IpAddr {
    let [_, a, b, c] = unique().to_be_bytes();
    IpAddr::V4(Ipv4Addr::new(10, a, b, c))
}

fn new_subject() -> String {
    format!("user-{}", unique())
}

fn limiter(limit: u32, window: Duration) -> RateLimiter {
    RateLimiter::new(&redis_url(), limit, window, Duration::from_millis(500)).unwrap()
}

fn tokens() -> Tokens {
    Tokens::new(SECRET).unwrap()
}

/// Nothing here reaches the database: `/healthz` and `/stats` do not need it.
fn router(limiter: Option<RateLimiter>, tokens: Option<Tokens>) -> Router {
    let pool = PgPool::connect_lazy("postgres://nobody@127.0.0.1:1/none").unwrap();
    let stats = Arc::new(Stats::default());
    let (events, _receiver) = Events::channel(stats.clone(), 8);
    app(AppState {
        pool,
        events,
        stats,
        tokens,
        cache: None,
        limiter,
    })
}

async fn get(
    app: &Router,
    uri: &str,
    from: IpAddr,
    authorization: Option<&str>,
) -> (StatusCode, HeaderMap) {
    let mut request = Request::builder().uri(uri);
    if let Some(value) = authorization {
        request = request.header("authorization", value);
    }
    let mut request = request.body(Body::empty()).unwrap();
    request
        .extensions_mut()
        .insert(ConnectInfo(SocketAddr::new(from, 40000)));
    let response = app.clone().oneshot(request).await.unwrap();
    (response.status(), response.headers().clone())
}

fn bearer(subject: &str) -> String {
    format!("Bearer {}", tokens().issue(subject, Role::Admin, 60))
}

#[tokio::test]
async fn requests_over_the_limit_get_429_with_a_retry_after() {
    let limiter = limiter(3, Duration::from_secs(60));
    let app = router(Some(limiter.clone()), None);
    let ip = new_ip();

    for _ in 0..3 {
        assert_eq!(get(&app, "/stats", ip, None).await.0, StatusCode::OK);
    }
    let (status, headers) = get(&app, "/stats", ip, None).await;

    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    let wait: u64 = headers["retry-after"].to_str().unwrap().parse().unwrap();
    assert!((1..=60).contains(&wait), "Retry-After was {wait}");
    assert_eq!((limiter.allowed(), limiter.limited()), (3, 1));
}

#[tokio::test]
async fn one_caller_going_over_does_not_slow_another() {
    let app = router(Some(limiter(1, Duration::from_secs(60))), None);
    let (busy, quiet) = (new_ip(), new_ip());

    assert_eq!(get(&app, "/stats", busy, None).await.0, StatusCode::OK);
    assert_eq!(
        get(&app, "/stats", busy, None).await.0,
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(get(&app, "/stats", quiet, None).await.0, StatusCode::OK);
}

#[tokio::test]
async fn the_health_check_is_never_limited() {
    let limiter = limiter(1, Duration::from_secs(60));
    let app = router(Some(limiter.clone()), None);
    let ip = new_ip();

    for _ in 0..5 {
        assert_eq!(get(&app, "/healthz", ip, None).await.0, StatusCode::OK);
    }

    assert_eq!((limiter.allowed(), limiter.limited()), (0, 0));
}

#[tokio::test]
async fn a_token_is_counted_by_its_subject_wherever_it_comes_from() {
    let app = router(Some(limiter(2, Duration::from_secs(60))), Some(tokens()));
    let (ana, ben) = (new_subject(), new_subject());

    // The same subject from three different addresses shares one count.
    assert_eq!(
        get(&app, "/stats", new_ip(), Some(&bearer(&ana))).await.0,
        StatusCode::OK
    );
    assert_eq!(
        get(&app, "/stats", new_ip(), Some(&bearer(&ana))).await.0,
        StatusCode::OK
    );
    assert_eq!(
        get(&app, "/stats", new_ip(), Some(&bearer(&ana))).await.0,
        StatusCode::TOO_MANY_REQUESTS
    );
    // Another subject has its own count.
    assert_eq!(
        get(&app, "/stats", new_ip(), Some(&bearer(&ben))).await.0,
        StatusCode::OK
    );
}

#[tokio::test]
async fn a_caller_without_a_valid_token_is_counted_by_address() {
    let app = router(Some(limiter(2, Duration::from_secs(60))), Some(tokens()));
    let ip = new_ip();

    assert_eq!(
        get(&app, "/stats", ip, None).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        get(&app, "/stats", ip, Some("Bearer rubbish")).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        get(&app, "/stats", ip, None).await.0,
        StatusCode::TOO_MANY_REQUESTS
    );
}

#[tokio::test]
async fn the_count_starts_again_when_the_window_ends() {
    let app = router(Some(limiter(1, Duration::from_millis(300))), None);
    let ip = new_ip();

    assert_eq!(get(&app, "/stats", ip, None).await.0, StatusCode::OK);
    assert_eq!(
        get(&app, "/stats", ip, None).await.0,
        StatusCode::TOO_MANY_REQUESTS
    );
    tokio::time::sleep(Duration::from_millis(600)).await;

    assert_eq!(get(&app, "/stats", ip, None).await.0, StatusCode::OK);
}

#[tokio::test]
async fn asking_again_does_not_move_the_end_of_the_window() {
    let app = router(Some(limiter(1, Duration::from_millis(600))), None);
    let ip = new_ip();

    assert_eq!(get(&app, "/stats", ip, None).await.0, StatusCode::OK);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        get(&app, "/stats", ip, None).await.0,
        StatusCode::TOO_MANY_REQUESTS
    );
    // The window began at the first request, so it is over by now even though
    // the caller kept asking in between.
    tokio::time::sleep(Duration::from_millis(500)).await;

    assert_eq!(get(&app, "/stats", ip, None).await.0, StatusCode::OK);
}

#[tokio::test]
async fn without_a_limiter_nothing_is_limited() {
    let app = router(None, None);
    let ip = new_ip();

    for _ in 0..20 {
        assert_eq!(get(&app, "/stats", ip, None).await.0, StatusCode::OK);
    }
}

#[tokio::test]
async fn with_redis_down_every_request_goes_through() {
    let limiter = RateLimiter::new(
        "redis://127.0.0.1:1",
        1,
        Duration::from_secs(60),
        Duration::from_millis(50),
    )
    .unwrap();
    let app = router(Some(limiter.clone()), None);
    let ip = new_ip();

    let started = Instant::now();
    for _ in 0..3 {
        assert_eq!(get(&app, "/stats", ip, None).await.0, StatusCode::OK);
    }

    assert!(limiter.errors() >= 3, "every failure must be counted");
    assert_eq!(limiter.limited(), 0);
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "a dead Redis must not make requests wait"
    );
}
