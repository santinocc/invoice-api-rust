//! A limit on how many requests one caller may make in a time window, counted in Redis.
//! Like the cache, it fails open: if Redis is down or slow the request goes through.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use axum::extract::{ConnectInfo, Request, State};
use axum::http::header::AUTHORIZATION;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use redis::aio::{ConnectionManager, ConnectionManagerConfig};
use tokio::time::timeout;

use crate::auth::Role;
use crate::error::ApiError;
use crate::http::AppState;

/// `RATE_LIMIT_PER_MINUTE`: unset is off, otherwise a whole number of at least 1.
pub fn limit_from(value: Option<&str>) -> Result<Option<u32>, String> {
    let Some(text) = value else {
        return Ok(None);
    };
    match text.parse::<u32>() {
        Ok(limit) if limit >= 1 => Ok(Some(limit)),
        _ => Err(String::from(
            "RATE_LIMIT_PER_MINUTE must be a whole number of at least 1",
        )),
    }
}

/// What the limiter says about one request.
#[derive(Debug, PartialEq, Eq)]
pub enum Verdict {
    Allowed,
    /// Too many: the caller may try again after this many seconds.
    Limited {
        retry_after_secs: u64,
    },
}

#[derive(Default)]
struct Counters {
    allowed: AtomicU64,
    limited: AtomicU64,
    errors: AtomicU64,
}

#[derive(Clone)]
pub struct RateLimiter {
    connection: ConnectionManager,
    limit: u32,
    window: Duration,
    patience: Duration,
    counters: Arc<Counters>,
}

impl RateLimiter {
    /// Allows `limit` requests per caller in each `window`. Does not connect yet:
    /// the first request does. `patience` is how long Redis may take for one check.
    pub fn new(
        url: &str,
        limit: u32,
        window: Duration,
        patience: Duration,
    ) -> Result<RateLimiter, redis::RedisError> {
        let client = redis::Client::open(url)?;
        let config = ConnectionManagerConfig::new()
            .set_connection_timeout(Some(patience))
            .set_response_timeout(Some(patience))
            .set_number_of_retries(1);
        Ok(RateLimiter {
            connection: ConnectionManager::new_lazy_with_config(client, config)?,
            limit,
            window,
            patience,
            counters: Arc::new(Counters::default()),
        })
    }

    pub fn allowed(&self) -> u64 {
        self.counters.allowed.load(Ordering::Relaxed)
    }

    pub fn limited(&self) -> u64 {
        self.counters.limited.load(Ordering::Relaxed)
    }

    pub fn errors(&self) -> u64 {
        self.counters.errors.load(Ordering::Relaxed)
    }

    /// Counts one request from `who` and says whether it may go on.
    #[tracing::instrument(name = "rate_limit.check", skip_all)]
    pub async fn check(&self, who: &str) -> Verdict {
        match timeout(self.patience, self.count(who)).await {
            Ok(Ok(count)) if count.requests > i64::from(self.limit) => {
                self.counters.limited.fetch_add(1, Ordering::Relaxed);
                metrics::counter!("rate_limit_requests_total", "result" => "limited").increment(1);
                Verdict::Limited {
                    retry_after_secs: (count.millis_left.max(0) as u64).div_ceil(1000).max(1),
                }
            }
            Ok(Ok(_)) => {
                self.counters.allowed.fetch_add(1, Ordering::Relaxed);
                metrics::counter!("rate_limit_requests_total", "result" => "allowed").increment(1);
                Verdict::Allowed
            }
            Ok(Err(error)) => self.failed(&error.to_string()),
            Err(_) => self.failed("timed out"),
        }
    }

    /// One round trip, all or nothing: add one to the counter, give it a lifetime if it has
    /// none yet (`NX`), and read how long it has left. The first request of a window starts
    /// the clock; when the key expires the count starts again from zero.
    async fn count(&self, who: &str) -> redis::RedisResult<Count> {
        let key = format!("rate:{who}");
        let mut connection = self.connection.clone();
        let (requests, _, millis_left): (i64, i64, i64) = redis::pipe()
            .atomic()
            .cmd("INCR")
            .arg(&key)
            .cmd("PEXPIRE")
            .arg(&key)
            .arg(self.window.as_millis() as u64)
            .arg("NX")
            .cmd("PTTL")
            .arg(&key)
            .query_async(&mut connection)
            .await?;
        Ok(Count {
            requests,
            millis_left,
        })
    }

    /// Redis is in trouble: count it, log the first one and every thousandth, let the request in.
    fn failed(&self, why: &str) -> Verdict {
        let so_far = self.counters.errors.fetch_add(1, Ordering::Relaxed) + 1;
        metrics::counter!("rate_limit_requests_total", "result" => "error").increment(1);
        if so_far == 1 || so_far.is_multiple_of(1000) {
            tracing::warn!(errors_so_far = so_far, %why, "rate limit check failed");
        }
        Verdict::Allowed
    }
}

struct Count {
    requests: i64,
    millis_left: i64,
}

/// Who is asking: the subject of a valid token, otherwise the address of the connection.
/// A caller with a bad or missing token is counted by address, so guessing tokens is limited too.
fn caller(state: &AppState, request: &Request) -> String {
    if let Some(tokens) = &state.tokens
        && let Some(header) = request
            .headers()
            .get(AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
        && let Ok(claims) = tokens.check(Some(header), Role::Reader)
    {
        return format!("sub:{}", claims.sub);
    }
    let address = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|info| info.0.ip().to_string())
        .unwrap_or_else(|| String::from("unknown"));
    format!("ip:{address}")
}

/// The layer that runs before every handler. `/healthz` is never limited: probes must get through.
pub async fn limit(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let Some(limiter) = &state.limiter else {
        return next.run(request).await;
    };
    if request.uri().path() == "/healthz" {
        return next.run(request).await;
    }
    match limiter.check(&caller(&state, &request)).await {
        Verdict::Allowed => next.run(request).await,
        Verdict::Limited { retry_after_secs } => {
            ApiError::TooManyRequests(retry_after_secs).into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_limit_is_off_unless_it_is_set() {
        assert_eq!(limit_from(None), Ok(None));
        assert_eq!(limit_from(Some("100")), Ok(Some(100)));
        assert_eq!(limit_from(Some("1")), Ok(Some(1)));
    }

    #[test]
    fn the_limit_refuses_anything_but_a_positive_whole_number() {
        for bad in ["0", "-5", "ten", "", "1.5", " 5"] {
            assert!(limit_from(Some(bad)).is_err(), "{bad:?} should be refused");
        }
    }

    #[tokio::test]
    async fn only_the_first_and_every_thousandth_failure_is_logged() {
        let limiter = RateLimiter::new(
            "redis://127.0.0.1:1",
            10,
            Duration::from_secs(60),
            Duration::from_millis(50),
        )
        .unwrap();

        let logged = crate::telemetry::capture(|| {
            for _ in 0..2000 {
                assert_eq!(limiter.failed("boom"), Verdict::Allowed);
            }
        });

        let lines: Vec<&str> = logged.lines().collect();
        assert_eq!(lines.len(), 3, "{logged}");
        assert!(lines[0].contains("errors_so_far=1 "), "{}", lines[0]);
        assert!(lines[2].contains("errors_so_far=2000 "), "{}", lines[2]);
    }

    #[test]
    fn a_bad_address_is_refused_at_once() {
        let made = RateLimiter::new(
            "not a url",
            10,
            Duration::from_secs(60),
            Duration::from_millis(50),
        );
        assert!(made.is_err());
    }
}
