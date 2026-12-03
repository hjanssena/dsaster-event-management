//! Captures what the service logs (ADR-012). Each test installs the production
//! subscriber (`telemetry::subscriber`) as its thread's default, writing into a
//! buffer of its own, so parallel tests never see each other's lines.
//!
//! `#[tokio::test]` runs on the current thread, so everything a test drives
//! through the router is logged on that thread.

use std::io;
use std::sync::{Arc, Mutex};

use serde_json::Value;
use tracing::subscriber::DefaultGuard;
use tracing_subscriber::fmt::MakeWriter;

use eventManagement_api::config::{LogConfig, LogFormat};
use eventManagement_api::telemetry;

/// The lines written while the capture is installed.
#[derive(Clone, Default)]
pub struct LogCapture {
    buffer: Arc<Mutex<Vec<u8>>>,
}

/// The installed capture. Lines are captured until it is dropped.
pub struct Capture {
    pub logs: LogCapture,
    _guard: DefaultGuard,
    _provider: opentelemetry_sdk::trace::SdkTracerProvider,
}

/// Installs the service's subscriber with this configuration for the current
/// thread, writing into a buffer.
pub fn capture(log: &LogConfig) -> Capture {
    let logs = LogCapture::default();
    let provider = telemetry::tracer_provider();
    let subscriber = telemetry::subscriber(log, telemetry::tracer(&provider), logs.clone());
    Capture {
        logs,
        _guard: tracing::subscriber::set_default(subscriber),
        _provider: provider,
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
