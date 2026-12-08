//! What the program says about itself: which format the log lines have and how much is logged.

use std::io::IsTerminal;

use tracing_subscriber::EnvFilter;
use tracing_subscriber::filter::LevelFilter;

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

/// Starts the logging for the whole program. How much is logged comes from `RUST_LOG`
/// (for example `debug`, or `invoice_api_rust=debug,sqlx=warn`); the default is `info`.
/// A `RUST_LOG` that cannot be read is an error, not a silent fallback.
pub fn init_logging(format: LogFormat) -> Result<(), String> {
    let filter = EnvFilter::builder()
        .with_default_directive(LevelFilter::INFO.into())
        .from_env()
        .map_err(|error| format!("RUST_LOG is not valid: {error}"))?;
    let builder = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(std::io::stdout().is_terminal());
    let started = match format {
        LogFormat::Pretty => builder.try_init(),
        LogFormat::Json => builder.json().try_init(),
    };
    started.map_err(|error| error.to_string())
}

/// Runs `run` with a logger that writes into a string, and returns what was logged.
#[cfg(test)]
pub(crate) fn capture(run: impl FnOnce()) -> String {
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

    let sink = Sink(Arc::default());
    let subscriber = tracing_subscriber::fmt()
        .with_writer(sink.clone())
        .with_ansi(false)
        .finish();
    tracing::subscriber::with_default(subscriber, run);
    let bytes = sink.0.lock().unwrap().clone();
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
    fn capture_returns_what_was_logged() {
        let logged = capture(|| tracing::info!(answer = 42, "hello"));
        assert!(logged.contains("hello"), "{logged}");
        assert!(logged.contains("answer=42"), "{logged}");
    }
}
