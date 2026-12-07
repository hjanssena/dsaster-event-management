//! Logs, trace context and span export (ADR-012).
//!
//! [`build`] makes the one subscriber that serves `main.rs` and the tests:
//!
//! - An OpenTelemetry layer turns `tracing` spans at `INFO` and above into
//!   OpenTelemetry spans, so each has a trace id and a span id. It activates a
//!   span's context while the span is entered.
//! - A fmt layer writes each record that passes `LOG_LEVEL` as one JSON object
//!   per line (`LOG_FORMAT=json`) or as a readable line (`LOG_FORMAT=text`).
//!
//! The two layers have their own filters: `LOG_LEVEL` decides which lines are
//! written, never which spans exist, so a quiet level keeps every trace.
//!
//! When `OTEL_EXPORTER_OTLP_ENDPOINT` is set, ended spans are queued and sent in
//! batches over OTLP/HTTP protobuf by a batch processor on its own thread, so a
//! slow or missing collector never holds up a request. Every setting is passed
//! in code from `AppConfig`: the SDK's own `OTEL_*` variables have no effect.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::time::Duration;

use opentelemetry::propagation::TextMapPropagator;
use opentelemetry::trace::{TraceContextExt, TracerProvider};
use opentelemetry_otlp::{Protocol, RetryPolicy, WithExportConfig, WithHttpConfig};
use opentelemetry_sdk::Resource;
use opentelemetry_sdk::propagation::TraceContextPropagator;
use opentelemetry_sdk::trace::{
    BatchConfigBuilder, BatchSpanProcessor, Sampler, SdkTracer, SdkTracerProvider, SpanLimits,
};
use serde_json::{Map, Value};
use tracing::field::{Field, Visit};
use tracing::{Event, Subscriber};
use tracing_subscriber::filter::LevelFilter;
use tracing_subscriber::fmt::format::Writer;
use tracing_subscriber::fmt::{FmtContext, FormatEvent, FormatFields, MakeWriter};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::{EnvFilter, Layer, Registry};

use crate::config::{LogConfig, LogFormat, RetryConfig, TraceExportConfig};

/// Name of the tracer that creates Event Service's spans.
const TRACER_NAME: &str = "event-management";

/// Path of the OTLP/HTTP traces receiver, appended to the endpoint.
const TRACES_PATH: &str = "/v1/traces";

/// Keys every JSON line owns. An event field with one of these names is written
/// as `field.<name>` instead, so it can never replace them.
const RESERVED_KEYS: [&str; 6] = [
    "timestamp",
    "level",
    "target",
    "message",
    "trace_id",
    "span_id",
];

/// What `main.rs` keeps for the life of the process: the tracer provider, which
/// holds the span export queue.
///
/// Call [`Telemetry::shutdown`] before exit to send the queued spans. Dropping
/// it shuts down the same way, so the SDK's own fixed wait is never used.
pub struct Telemetry {
    provider: SdkTracerProvider,
    flush_timeout: Duration,
    export_error: Option<String>,
}

impl Telemetry {
    /// Sends the spans still queued and stops the export thread, waiting at most
    /// `OTEL_EXPORTER_OTLP_TIMEOUT_MS`. Blocks the calling thread: call it from
    /// `spawn_blocking` inside Tokio.
    pub fn shutdown(self) -> Result<(), String> {
        self.provider
            .shutdown_with_timeout(self.flush_timeout)
            .map_err(|err| err.to_string())
    }

    /// Why span export is off although an endpoint is set, if it is.
    pub fn export_error(&self) -> Option<&str> {
        self.export_error.as_deref()
    }
}

impl Drop for Telemetry {
    fn drop(&mut self) {
        // Already shut down returns an error that means nothing here.
        let _ = self.provider.shutdown_with_timeout(self.flush_timeout);
    }
}

/// Installs the subscriber for the process, writing to stdout.
pub fn init(log: &LogConfig, export: &TraceExportConfig, retry: &RetryConfig) -> Telemetry {
    let (subscriber, telemetry) = build(log, export, retry, std::io::stdout);
    tracing::subscriber::set_global_default(subscriber)
        .expect("a global tracing subscriber was already set");
    if let Some(err) = telemetry.export_error() {
        tracing::error!(error = %err, "span export is off: the OTLP exporter could not be built");
    }
    telemetry
}

/// The service's subscriber, writing lines to `make_writer`, and the
/// [`Telemetry`] that owns its tracer provider. `main.rs` passes stdout; tests
/// pass a buffer and a stub collector, so they run the production code.
pub fn build<W>(
    log: &LogConfig,
    export: &TraceExportConfig,
    retry: &RetryConfig,
    make_writer: W,
) -> (
    impl Subscriber + Send + Sync + for<'a> LookupSpan<'a>,
    Telemetry,
)
where
    W: for<'w> MakeWriter<'w> + Send + Sync + 'static,
{
    let (provider, export_error) = tracer_provider(export, retry);
    let subscriber = subscriber(log, tracer(&provider), make_writer);
    let telemetry = Telemetry {
        provider,
        flush_timeout: export.timeout,
        export_error,
    };
    (subscriber, telemetry)
}

/// The tracer provider, configured only from `export` and `retry`:
///
/// - It continues a caller's sampling decision and samples every new trace, as
///   Traefik does (`ParentBased(AlwaysOn)`).
/// - Span limits are the SDK's defaults, pinned; the resource holds only
///   `service.name`.
/// - With an endpoint, ended spans go to a batch processor that sends them to
///   `<endpoint>/v1/traces`. Without one, they are dropped.
///
/// Returns the reason export is off when the exporter could not be built.
fn tracer_provider(
    export: &TraceExportConfig,
    retry: &RetryConfig,
) -> (SdkTracerProvider, Option<String>) {
    let builder = SdkTracerProvider::builder()
        .with_sampler(Sampler::ParentBased(Box::new(Sampler::AlwaysOn)))
        .with_span_limits(SpanLimits::default())
        .with_resource(resource(&export.service_name));

    let Some(endpoint) = &export.endpoint else {
        return (builder.build(), None);
    };
    match span_processor(endpoint, export, retry) {
        Ok(processor) => (builder.with_span_processor(processor).build(), None),
        Err(err) => (builder.build(), Some(err)),
    }
}

/// The OTLP/HTTP exporter in a batch processor, with every setting explicit so
/// `OTEL_BSP_*` and `OTEL_EXPORTER_OTLP_TRACES_*` change nothing.
fn span_processor(
    endpoint: &str,
    export: &TraceExportConfig,
    retry: &RetryConfig,
) -> Result<BatchSpanProcessor, String> {
    let exporter = opentelemetry_otlp::SpanExporter::builder()
        .with_http()
        .with_endpoint(format!("{endpoint}{TRACES_PATH}"))
        .with_protocol(Protocol::HttpBinary)
        .with_timeout(export.timeout)
        .with_retry_policy(retry_policy(retry))
        .build()
        .map_err(|err| err.to_string())?;

    let batch = BatchConfigBuilder::default()
        .with_scheduled_delay(export.interval)
        .with_max_queue_size(export.max_queue_size)
        .with_max_export_batch_size(export.batch_size)
        .build();

    Ok(BatchSpanProcessor::builder(exporter)
        .with_batch_config(batch)
        .build())
}

/// Resource shared by spans and metrics: only `service.name`, ignoring
/// `OTEL_RESOURCE_ATTRIBUTES` (ADR-012).
pub(crate) fn resource(service_name: &str) -> Resource {
    Resource::builder_empty()
        .with_service_name(service_name.to_string())
        .build()
}

/// Export retries follow ADR-008: `RETRY_MAX_ATTEMPTS` attempts in all, waits
/// from `RETRY_BASE_DELAY_MS` doubling up to `RETRY_MAX_DELAY_MS`. The exporter
/// adds jitter instead of drawing the whole wait, so it is capped at the base
/// delay. The exporter also stops retrying once `OTEL_EXPORTER_OTLP_TIMEOUT_MS`
/// has passed since the first attempt.
pub(crate) fn retry_policy(retry: &RetryConfig) -> RetryPolicy {
    RetryPolicy::default()
        .with_max_retries(retry.max_attempts.saturating_sub(1) as usize)
        .with_initial_delay(retry.base_delay)
        .with_max_delay(retry.max_delay)
        .with_max_jitter(retry.base_delay)
}

/// A tracer from `provider` with Event Service's tracer name.
fn tracer(provider: &SdkTracerProvider) -> SdkTracer {
    provider.tracer(TRACER_NAME)
}

/// Reads and writes W3C `traceparent`/`tracestate`. A local instance, not the
/// global propagator, so no code depends on process-wide state.
pub fn propagator() -> TraceContextPropagator {
    TraceContextPropagator::new()
}

/// The W3C headers of `context`, sorted by name, without the empty `tracestate`
/// the propagator writes when the trace has none. Empty outside a valid trace.
pub fn trace_headers(context: &opentelemetry::Context) -> BTreeMap<String, String> {
    let mut carrier: HashMap<String, String> = HashMap::new();
    propagator().inject_context(context, &mut carrier);
    carrier
        .into_iter()
        .filter(|(_, value)| !value.is_empty())
        .collect()
}

/// The subscriber: lines to `make_writer` filtered by `LOG_LEVEL`, and spans
/// from `INFO` up to `tracer`.
///
/// # Panics
///
/// If `log.level` is not a valid filter directive. `AppConfig` has already
/// checked it, so this only happens with a hand-built `LogConfig`.
fn subscriber<W>(
    log: &LogConfig,
    tracer: SdkTracer,
    make_writer: W,
) -> impl Subscriber + Send + Sync + for<'a> LookupSpan<'a>
where
    W: for<'w> MakeWriter<'w> + Send + Sync + 'static,
{
    let level = EnvFilter::builder()
        .parse(&log.level)
        .unwrap_or_else(|err| panic!("invalid LOG_LEVEL {:?}: {err}", log.level));

    let lines: Box<dyn Layer<Registry> + Send + Sync> = match log.format {
        LogFormat::Json => tracing_subscriber::fmt::layer()
            .event_format(JsonLines)
            .with_writer(make_writer)
            .with_filter(level)
            .boxed(),
        LogFormat::Text => tracing_subscriber::fmt::layer()
            .with_ansi(false)
            .with_writer(make_writer)
            .with_filter(level)
            .boxed(),
    };

    let spans = tracing_opentelemetry::layer()
        .with_tracer(tracer)
        .with_filter(LevelFilter::INFO);

    Registry::default().with(lines).with(spans)
}

/// One JSON object per line: `timestamp` (RFC 3339, UTC), `level`, `target`,
/// `message`, the event's fields, and `trace_id`/`span_id` when a traced span
/// is active.
struct JsonLines;

impl<S, N> FormatEvent<S, N> for JsonLines
where
    S: Subscriber + for<'a> LookupSpan<'a>,
    N: for<'a> FormatFields<'a> + 'static,
{
    fn format_event(
        &self,
        _ctx: &FmtContext<'_, S, N>,
        mut writer: Writer<'_>,
        event: &Event<'_>,
    ) -> fmt::Result {
        writeln!(writer, "{}", json_line(event))
    }
}

/// The JSON object for one event, as a string without a line break.
fn json_line(event: &Event<'_>) -> String {
    let metadata = event.metadata();
    let mut fields = FieldsVisitor::default();
    event.record(&mut fields);

    let mut line = Map::new();
    line.insert(
        "timestamp".into(),
        chrono::Utc::now()
            .to_rfc3339_opts(chrono::SecondsFormat::Micros, true)
            .into(),
    );
    line.insert("level".into(), metadata.level().as_str().into());
    line.insert("target".into(), metadata.target().into());
    line.insert("message".into(), fields.message.unwrap_or_default().into());

    // The OpenTelemetry layer attaches the entered span's context on enter.
    let context = opentelemetry::Context::current();
    let span = context.span();
    let span_context = span.span_context();
    if span_context.is_valid() {
        line.insert(
            "trace_id".into(),
            span_context.trace_id().to_string().into(),
        );
        line.insert("span_id".into(), span_context.span_id().to_string().into());
    }

    for (name, value) in fields.values {
        let key = if RESERVED_KEYS.contains(&name.as_str()) {
            format!("field.{name}")
        } else {
            name
        };
        line.insert(key, value);
    }

    // serde_json escapes control characters, so the line has no line break.
    Value::Object(line).to_string()
}

/// Collects an event's message and fields, keeping each field's JSON type.
#[derive(Default)]
struct FieldsVisitor {
    message: Option<String>,
    values: Vec<(String, Value)>,
}

impl FieldsVisitor {
    fn insert(&mut self, field: &Field, value: Value) {
        if field.name() == "message" {
            self.message = Some(match value {
                Value::String(text) => text,
                other => other.to_string(),
            });
        } else {
            self.values.push((field.name().to_string(), value));
        }
    }
}

impl Visit for FieldsVisitor {
    fn record_f64(&mut self, field: &Field, value: f64) {
        let value = serde_json::Number::from_f64(value)
            .map(Value::Number)
            .unwrap_or_else(|| Value::String(value.to_string()));
        self.insert(field, value);
    }

    fn record_i64(&mut self, field: &Field, value: i64) {
        self.insert(field, value.into());
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        self.insert(field, value.into());
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        self.insert(field, value.into());
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        self.insert(field, value.into());
    }

    fn record_error(&mut self, field: &Field, value: &(dyn std::error::Error + 'static)) {
        self.insert(field, value.to_string().into());
    }

    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        self.insert(field, format!("{value:?}").into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io;
    use std::sync::{Arc, Mutex};

    /// A writer into a shared buffer.
    #[derive(Clone, Default)]
    struct Buffer(Arc<Mutex<Vec<u8>>>);

    impl io::Write for Buffer {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl<'w> MakeWriter<'w> for Buffer {
        type Writer = Buffer;

        fn make_writer(&'w self) -> Self::Writer {
            self.clone()
        }
    }

    impl Buffer {
        fn text(&self) -> String {
            String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
        }
    }

    /// Runs `body` under the service's subscriber and returns what it wrote.
    fn written(format: LogFormat, level: &str, body: impl FnOnce()) -> String {
        let buffer = Buffer::default();
        let log = LogConfig {
            format,
            level: level.to_string(),
        };
        let export = TraceExportConfig {
            endpoint: None,
            service_name: "event-management".to_string(),
            timeout: Duration::from_millis(100),
            interval: Duration::from_millis(100),
            max_queue_size: 16,
            batch_size: 16,
        };
        let retry = RetryConfig {
            max_attempts: 1,
            base_delay: Duration::from_millis(1),
            max_delay: Duration::from_millis(1),
        };
        let (subscriber, _telemetry) = build(&log, &export, &retry, buffer.clone());
        tracing::subscriber::with_default(subscriber, body);
        buffer.text()
    }

    fn json_lines(text: &str) -> Vec<Value> {
        text.lines()
            .map(|line| serde_json::from_str(line).unwrap_or_else(|e| panic!("{e}: {line}")))
            .collect()
    }

    #[test]
    fn record_with_fields_is_one_json_line() {
        let text = written(LogFormat::Json, "info", || {
            tracing::warn!(attempt = 2, retried = true, "Venue Service answered 503");
        });
        let lines = json_lines(&text);
        assert_eq!(lines.len(), 1, "{text}");
        let line = &lines[0];
        assert_eq!(line["level"], "WARN");
        assert_eq!(line["message"], "Venue Service answered 503");
        assert_eq!(line["attempt"], 2);
        assert_eq!(line["retried"], true);
        assert!(line["target"].as_str().unwrap().contains("telemetry"));
        let timestamp = line["timestamp"].as_str().unwrap();
        assert!(timestamp.ends_with('Z'), "{timestamp}");
        chrono::DateTime::parse_from_rfc3339(timestamp).unwrap();
    }

    #[test]
    fn message_with_quotes_and_line_breaks_stays_on_one_line() {
        let message = "a \"quoted\"\nsecond line";
        let text = written(LogFormat::Json, "info", || tracing::info!("{message}"));
        assert_eq!(text.lines().count(), 1, "{text}");
        assert_eq!(json_lines(&text)[0]["message"], message);
    }

    #[test]
    fn reserved_field_names_do_not_replace_the_line_keys() {
        let text = written(LogFormat::Json, "info", || {
            tracing::info!(level = "custom", trace_id = "mine", "fields");
        });
        let line = &json_lines(&text)[0];
        assert_eq!(line["level"], "INFO");
        assert_eq!(line["field.level"], "custom");
        assert_eq!(line["field.trace_id"], "mine");
        assert!(line.get("trace_id").is_none(), "{line}");
    }

    #[test]
    fn line_inside_a_span_carries_its_ids() {
        let text = written(LogFormat::Json, "info", || {
            let span = tracing::info_span!("work");
            let _entered = span.enter();
            tracing::info!("inside");
        });
        let line = &json_lines(&text)[0];
        let trace_id = line["trace_id"].as_str().unwrap();
        let span_id = line["span_id"].as_str().unwrap();
        assert_eq!(trace_id.len(), 32, "{trace_id}");
        assert_eq!(span_id.len(), 16, "{span_id}");
        assert!(trace_id.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')));
        assert_ne!(trace_id, "0".repeat(32));
    }

    #[test]
    fn text_format_is_readable_and_not_json() {
        let text = written(LogFormat::Text, "info", || tracing::warn!("plain line"));
        let line = text.lines().next().unwrap();
        assert!(serde_json::from_str::<Value>(line).is_err(), "{line}");
        assert!(line.contains("WARN"), "{line}");
        assert!(line.contains("plain line"), "{line}");
    }
}
