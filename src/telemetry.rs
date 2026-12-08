//! What the program says about itself: which format the log lines have and how much is logged.

use std::io::IsTerminal;

use opentelemetry::trace::TracerProvider as _;
use opentelemetry_otlp::{SpanExporter, WithExportConfig};
use opentelemetry_sdk::Resource;
use opentelemetry_sdk::trace::{Sampler, SdkTracerProvider};
use tracing_subscriber::filter::LevelFilter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{EnvFilter, Layer};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogFormat {
    /// One readable line per event, for a person at a terminal.
    Pretty,
    /// One JSON object per line, for a log collector.
    Json,
}

/// `LOG_FORMAT`: unset or `pretty`, or `json`. Anything else is a mistake.
pub fn log_format_from(value: Option<&str>) -> Result<LogFormat, String> {
    match value {
        None | Some("pretty") => Ok(LogFormat::Pretty),
        Some("json") => Ok(LogFormat::Json),
        Some(_) => Err(String::from("LOG_FORMAT must be pretty or json")),
    }
}

/// Where the traces go and how many of them are kept.
#[derive(Debug, Clone, PartialEq)]
pub struct TraceExport {
    pub endpoint: String,
    /// From 0.0 (none) to 1.0 (all) of the traces that start in this service.
    pub ratio: f64,
}

/// `OTLP_ENDPOINT`: unset means no traces are sent. Otherwise the address of an
/// OpenTelemetry collector, for example Jaeger at `http://127.0.0.1:4317`.
pub fn endpoint_from(value: Option<&str>) -> Result<Option<String>, String> {
    match value {
        None => Ok(None),
        Some(text) if text.starts_with("http://") || text.starts_with("https://") => {
            Ok(Some(String::from(text)))
        }
        Some(_) => Err(String::from(
            "OTLP_ENDPOINT must start with http:// or https:// (do not leave it empty)",
        )),
    }
}

/// `TRACE_SAMPLE_RATIO`: unset is 1.0 (every trace). Otherwise a number from 0 to 1.
pub fn trace_ratio_from(value: Option<&str>) -> Result<f64, String> {
    let Some(text) = value else {
        return Ok(1.0);
    };
    match text.parse::<f64>() {
        Ok(ratio) if (0.0..=1.0).contains(&ratio) => Ok(ratio),
        _ => Err(String::from(
            "TRACE_SAMPLE_RATIO must be a number from 0 to 1",
        )),
    }
}

/// Which traces to keep. A request that arrives with a decision already made by its caller
/// would follow it; the ones that start here are kept with the chance `ratio`.
pub fn sampler(ratio: f64) -> Sampler {
    Sampler::ParentBased(Box::new(Sampler::TraceIdRatioBased(ratio)))
}

fn build_provider(export: &TraceExport) -> Result<SdkTracerProvider, String> {
    let exporter = SpanExporter::builder()
        .with_tonic()
        .with_endpoint(export.endpoint.clone())
        .build()
        .map_err(|error| error.to_string())?;
    Ok(SdkTracerProvider::builder()
        .with_batch_exporter(exporter)
        .with_sampler(sampler(export.ratio))
        .with_resource(
            Resource::builder()
                .with_service_name("invoice-api-rust")
                .build(),
        )
        .build())
}

/// Starts the logging, and the sending of traces if `traces` is given, for the whole program.
/// How much is logged comes from `RUST_LOG` (for example `debug`, or
/// `invoice_api_rust=debug,sqlx=warn`); the default is `info`. A `RUST_LOG` that cannot be
/// read is an error, not a silent fallback. The returned provider must be shut down before
/// the program ends, so the traces still waiting in its queue are sent.
pub fn init_telemetry(
    format: LogFormat,
    traces: Option<TraceExport>,
) -> Result<Option<SdkTracerProvider>, String> {
    let filter = EnvFilter::builder()
        .with_default_directive(LevelFilter::INFO.into())
        .from_env()
        .map_err(|error| format!("RUST_LOG is not valid: {error}"))?;
    let log_layer = match format {
        LogFormat::Pretty => tracing_subscriber::fmt::layer()
            .with_ansi(std::io::stdout().is_terminal())
            .boxed(),
        LogFormat::Json => tracing_subscriber::fmt::layer().json().boxed(),
    };
    let provider = traces.as_ref().map(build_provider).transpose()?;
    let trace_layer = provider.as_ref().map(|provider| {
        tracing_opentelemetry::layer().with_tracer(provider.tracer("invoice-api-rust"))
    });
    tracing_subscriber::registry()
        .with(filter)
        .with(log_layer)
        .with(trace_layer)
        .try_init()
        .map_err(|error| error.to_string())?;
    Ok(provider)
}

/// A logger that writes into a string. Test only.
#[cfg(test)]
fn recording() -> (
    std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
    impl tracing::Subscriber + Send + Sync,
) {
    use std::sync::{Arc, Mutex};
    use tracing_subscriber::fmt::MakeWriter;

    #[derive(Clone)]
    struct Sink(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for Sink {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl<'a> MakeWriter<'a> for Sink {
        type Writer = Sink;

        fn make_writer(&'a self) -> Sink {
            self.clone()
        }
    }

    // Every log call remembers whether anyone was listening the first time it ran. Tests run
    // in parallel, so one that runs before a capture would make the call remember "nobody".
    // A global subscriber that throws everything away keeps every call switched on;
    // the capture below then takes over on its own thread.
    static GLOBAL: std::sync::Once = std::sync::Once::new();
    GLOBAL.call_once(|| {
        let _ = tracing::subscriber::set_global_default(
            tracing_subscriber::fmt()
                .with_writer(std::io::sink)
                .with_max_level(tracing::Level::DEBUG)
                .finish(),
        );
    });

    let sink = Sink(Arc::default());
    let subscriber = tracing_subscriber::fmt()
        .with_writer(sink.clone())
        .with_ansi(false)
        .with_max_level(tracing::Level::DEBUG)
        .finish();
    (sink.0, subscriber)
}

/// Runs `run` with a logger that writes into a string, and returns what was logged.
#[cfg(test)]
pub(crate) fn capture(run: impl FnOnce()) -> String {
    let (written, subscriber) = recording();
    tracing::subscriber::with_default(subscriber, run);
    let bytes = written.lock().unwrap().clone();
    String::from_utf8(bytes).unwrap()
}

/// The same for async code. It only sees what runs on the current thread, which is
/// all of it in a `#[tokio::test]` (the default runtime has one thread).
#[cfg(test)]
pub(crate) async fn capture_async(run: impl Future<Output = ()>) -> String {
    let (written, subscriber) = recording();
    let guard = tracing::subscriber::set_default(subscriber);
    run.await;
    drop(guard);
    let bytes = written.lock().unwrap().clone();
    String::from_utf8(bytes).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_format_is_pretty_unless_it_says_json() {
        assert_eq!(log_format_from(None), Ok(LogFormat::Pretty));
        assert_eq!(log_format_from(Some("pretty")), Ok(LogFormat::Pretty));
        assert_eq!(log_format_from(Some("json")), Ok(LogFormat::Json));
    }

    #[test]
    fn the_format_refuses_other_words() {
        for bad in ["JSON", "text", ""] {
            assert!(log_format_from(Some(bad)).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn no_traces_are_sent_unless_an_endpoint_is_set() {
        assert_eq!(endpoint_from(None), Ok(None));
        assert_eq!(
            endpoint_from(Some("http://127.0.0.1:4317")),
            Ok(Some(String::from("http://127.0.0.1:4317")))
        );
    }

    #[test]
    fn an_endpoint_must_be_an_address() {
        for bad in ["", "127.0.0.1:4317", "jaeger"] {
            assert!(endpoint_from(Some(bad)).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn every_trace_is_kept_unless_a_ratio_says_otherwise() {
        assert_eq!(trace_ratio_from(None), Ok(1.0));
        assert_eq!(trace_ratio_from(Some("0")), Ok(0.0));
        assert_eq!(trace_ratio_from(Some("0.1")), Ok(0.1));
        assert_eq!(trace_ratio_from(Some("1")), Ok(1.0));
    }

    #[test]
    fn a_ratio_outside_zero_to_one_is_refused() {
        for bad in ["-0.1", "1.5", "all", "", "NaN"] {
            assert!(trace_ratio_from(Some(bad)).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn capture_returns_what_was_logged() {
        let logged = capture(|| tracing::info!(answer = 42, "hello"));
        assert!(logged.contains("hello"), "{logged}");
        assert!(logged.contains("answer=42"), "{logged}");
    }
}
