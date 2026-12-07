//! Captures what the service logs (ADR-012). Each test installs the production
//! subscriber (`telemetry::build`, without span export) as its thread's default, writing into a
//! buffer of its own, so parallel tests never see each other's lines.
//!
//! `#[tokio::test]` runs on the current thread, so everything a test drives
//! through the router is logged on that thread.

use std::io;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde_json::Value;
use tracing::Dispatch;
use tracing::subscriber::{DefaultGuard, NoSubscriber};
use tracing_subscriber::fmt::MakeWriter;

use eventManagement_api::config::{LogConfig, LogFormat, RetryConfig, TraceExportConfig};
use eventManagement_api::telemetry::{self, Telemetry};

/// The lines written while the capture is installed.
#[derive(Clone, Default)]
pub struct LogCapture {
    buffer: Arc<Mutex<Vec<u8>>>,
}

/// The installed capture. Lines are captured until it is dropped.
pub struct Capture {
    pub logs: LogCapture,
    _guard: DefaultGuard,
    _telemetry: Telemetry,
}

/// Installs the service's subscriber with this configuration for the current
/// thread, writing into a buffer.
pub fn capture(log: &LogConfig) -> Capture {
    let logs = LogCapture::default();
    keep_interest_shared();
    let (subscriber, telemetry) = telemetry::build(log, &no_export(), &one_attempt(), logs.clone());
    Capture {
        logs,
        _guard: tracing::subscriber::set_default(subscriber),
        _telemetry: telemetry,
    }
}

/// Registers a second dispatcher that lives as long as the process. While only one
/// dispatcher is registered, tracing-core caches each callsite's interest from
/// the subscriber of whichever thread reaches it first, so a parallel test without
/// a capture could disable a callsite for every capture. With two, the interest
/// combines every registered dispatcher, and a capture keeps its callsites enabled.
pub fn keep_interest_shared() {
    static ANCHOR: OnceLock<Dispatch> = OnceLock::new();
    ANCHOR.get_or_init(|| Dispatch::new(NoSubscriber::default()));
}

/// Span export off: spans get ids but are dropped when they end.
pub fn no_export() -> TraceExportConfig {
    TraceExportConfig {
        endpoint: None,
        service_name: "event-management".to_string(),
        timeout: Duration::from_millis(500),
        interval: Duration::from_millis(100),
        max_queue_size: 2048,
        batch_size: 512,
    }
}

/// Outgoing calls get one attempt.
pub fn one_attempt() -> RetryConfig {
    RetryConfig {
        max_attempts: 1,
        base_delay: Duration::from_millis(10),
        max_delay: Duration::from_millis(10),
    }
}

/// JSON lines filtered by `level` (a `LOG_LEVEL` value).
pub fn capture_json(level: &str) -> Capture {
    capture(&LogConfig {
        format: LogFormat::Json,
        level: level.to_string(),
    })
}

impl LogCapture {
    /// Everything written, as text.
    pub fn text(&self) -> String {
        String::from_utf8(self.buffer.lock().unwrap().clone()).unwrap()
    }

    /// Every line, parsed as JSON. Panics on a line that is not JSON.
    pub fn lines(&self) -> Vec<Value> {
        self.text()
            .lines()
            .map(|line| {
                serde_json::from_str(line).unwrap_or_else(|e| panic!("not JSON ({e}): {line}"))
            })
            .collect()
    }

    /// The lines whose `message` is `message`.
    pub fn with_message(&self, message: &str) -> Vec<Value> {
        self.lines()
            .into_iter()
            .filter(|line| line["message"] == message)
            .collect()
    }

    /// The one line whose `message` is `message`.
    pub fn one(&self, message: &str) -> Value {
        let lines = self.with_message(message);
        assert_eq!(lines.len(), 1, "{message:?} in:\n{}", self.text());
        lines.into_iter().next().unwrap()
    }
}

/// Appends to the capture's buffer.
pub struct CaptureWriter {
    buffer: Arc<Mutex<Vec<u8>>>,
}

impl io::Write for CaptureWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.buffer.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'w> MakeWriter<'w> for LogCapture {
    type Writer = CaptureWriter;

    fn make_writer(&'w self) -> Self::Writer {
        CaptureWriter {
            buffer: self.buffer.clone(),
        }
    }
}
