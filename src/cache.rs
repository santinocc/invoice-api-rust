//! A cache in Redis for single invoices. Redis being down or slow never fails a request:
//! every error is counted and logged, and the caller carries on as if the cache were empty.
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use redis::AsyncTypedCommands;
use redis::aio::{ConnectionManager, ConnectionManagerConfig};
use tokio::time::timeout;

/// `CACHE_ENABLED`: unset or `false` is off, `true` is on, anything else is a mistake.
pub fn enabled_from(value: Option<&str>) -> Result<bool, String> {
    match value {
        None | Some("false") => Ok(false),
        Some("true") => Ok(true),
        Some(_) => Err(String::from("CACHE_ENABLED must be true or false")),
    }
}

#[derive(Default)]
struct Counters {
    hits: AtomicU64,
    misses: AtomicU64,
    errors: AtomicU64,
}

#[derive(Clone)]
pub struct Cache {
    connection: ConnectionManager,
    ttl: Duration,
    patience: Duration,
    counters: Arc<Counters>,
}

impl Cache {
    /// Does not connect yet: the first call does, so a Redis that is down at start-up
    /// does not stop the service from starting. `patience` is how long any one call may take.
    pub fn new(url: &str, ttl: Duration, patience: Duration) -> Result<Cache, redis::RedisError> {
        let client = redis::Client::open(url)?;
        let config = ConnectionManagerConfig::new()
            .set_connection_timeout(Some(patience))
            .set_response_timeout(Some(patience))
            .set_number_of_retries(1);
        Ok(Cache {
            connection: ConnectionManager::new_lazy_with_config(client, config)?,
            ttl,
            patience,
            counters: Arc::new(Counters::default()),
        })
    }

    fn key(id: &str) -> String {
        format!("invoice:{id}")
    }

    pub fn hits(&self) -> u64 {
        self.counters.hits.load(Ordering::Relaxed)
    }

    pub fn misses(&self) -> u64 {
        self.counters.misses.load(Ordering::Relaxed)
    }

    pub fn errors(&self) -> u64 {
        self.counters.errors.load(Ordering::Relaxed)
    }

    /// The cached JSON of an invoice, or `None` for a miss or any trouble with Redis.
    #[tracing::instrument(name = "cache.get", skip_all, fields(id = %id))]
    pub async fn get(&self, id: &str) -> Option<String> {
        let mut connection = self.connection.clone();
        match timeout(self.patience, connection.get(Self::key(id))).await {
            Ok(Ok(Some(json))) => {
                self.counters.hits.fetch_add(1, Ordering::Relaxed);
                metrics::counter!("cache_requests_total", "result" => "hit").increment(1);
                Some(json)
            }
            Ok(Ok(None)) => {
                self.counters.misses.fetch_add(1, Ordering::Relaxed);
                metrics::counter!("cache_requests_total", "result" => "miss").increment(1);
                None
            }
            Ok(Err(error)) => {
                self.failed("get", &error.to_string());
                None
            }
            Err(_) => {
                self.failed("get", "timed out");
                None
            }
        }
    }

    /// Remembers the JSON for the time to live. A failure is counted and nothing more.
    #[tracing::instrument(name = "cache.put", skip_all, fields(id = %id))]
    pub async fn put(&self, id: &str, json: &str) {
        let mut connection = self.connection.clone();
        let millis = self.ttl.as_millis() as u64;
        match timeout(
            self.patience,
            connection.pset_ex(Self::key(id), json, millis),
        )
        .await
        {
            Ok(Ok(())) => {}
            Ok(Err(error)) => self.failed("put", &error.to_string()),
            Err(_) => self.failed("put", "timed out"),
        }
    }

    /// Counts the error. Logs the first one and then every thousandth, so an outage
    /// under load does not fill the log.
    fn failed(&self, what: &str, why: &str) {
        let so_far = self.counters.errors.fetch_add(1, Ordering::Relaxed) + 1;
        metrics::counter!("cache_requests_total", "result" => "error").increment(1);
        if so_far == 1 || so_far.is_multiple_of(1000) {
            tracing::warn!(operation = what, errors_so_far = so_far, %why, "cache call failed");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_is_off_unless_it_says_true() {
        assert_eq!(enabled_from(None), Ok(false));
        assert_eq!(enabled_from(Some("false")), Ok(false));
        assert_eq!(enabled_from(Some("true")), Ok(true));
    }

    #[test]
    fn the_switch_refuses_other_words() {
        assert!(enabled_from(Some("yes")).is_err());
        assert!(enabled_from(Some("")).is_err());
        assert!(enabled_from(Some("TRUE")).is_err());
    }

    #[test]
    fn keys_are_prefixed() {
        assert_eq!(Cache::key("abc"), "invoice:abc");
    }

    #[tokio::test]
    async fn only_the_first_and_every_thousandth_failure_is_logged() {
        let cache = Cache::new(
            "redis://127.0.0.1:1",
            Duration::from_secs(60),
            Duration::from_millis(50),
        )
        .unwrap();

        let logged = crate::telemetry::capture(|| {
            for _ in 0..2000 {
                cache.failed("get", "boom");
            }
        });

        let lines: Vec<&str> = logged.lines().collect();
        assert_eq!(lines.len(), 3, "{logged}");
        assert!(lines[0].contains("errors_so_far=1 "), "{}", lines[0]);
        assert!(lines[2].contains("errors_so_far=2000 "), "{}", lines[2]);
        assert_eq!(cache.errors(), 2000);
    }

    #[test]
    fn a_bad_address_is_refused_at_once() {
        let made = Cache::new(
            "not a url",
            Duration::from_secs(60),
            Duration::from_millis(50),
        );
        assert!(made.is_err());
    }
}
