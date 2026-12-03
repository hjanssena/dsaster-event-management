//! A stub OpenTelemetry collector for tests (ADR-012): it accepts OTLP/HTTP
//! protobuf on `POST /v1/traces`, decodes the spans, can answer scripted
//! failures and delays, and records every request it receives.
//!
//! It runs on its own thread and Tokio runtime, so the exporter's thread and a
//! blocking `Telemetry::shutdown` never wait on the test's runtime.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::{
    Router,
    body::Bytes,
    extract::State,
    http::{HeaderMap, Method, StatusCode, Uri, header},
    response::{IntoResponse, Response},
};
use opentelemetry_proto::tonic::collector::trace::v1::ExportTraceServiceRequest;
use opentelemetry_proto::tonic::common::v1::{AnyValue, any_value};
use opentelemetry_proto::tonic::trace::v1::Span;
use prost::Message;
use tokio::sync::oneshot;

use eventManagement_api::config::{RetryConfig, TraceExportConfig};

pub use super::venue_stub::Scripted;

/// The OTLP status code of a span marked as an error.
pub const STATUS_CODE_ERROR: i32 = 2;
/// The OTLP kind of a server span.
pub const SPAN_KIND_SERVER: i32 = 2;
/// The OTLP kind of a client span.
pub const SPAN_KIND_CLIENT: i32 = 3;
/// The OTLP kind of a producer span.
pub const SPAN_KIND_PRODUCER: i32 = 4;

/// A request the stub received, on any path.
#[derive(Debug, Clone)]
pub struct ReceivedRequest {
    pub method: String,
    pub path: String,
    pub content_type: Option<String>,
    /// The status the stub answered.
    pub status: u16,
}

/// A span the stub accepted, with its resource's `service.name`.
#[derive(Debug, Clone)]
pub struct ReceivedSpan {
    pub service_name: Option<String>,
    pub span: Span,
}

impl ReceivedSpan {
    pub fn name(&self) -> &str {
        &self.span.name
    }

    pub fn trace_id(&self) -> String {
        hex(&self.span.trace_id)
    }

    /// Empty for a span that starts its trace.
    pub fn parent_span_id(&self) -> String {
        hex(&self.span.parent_span_id)
    }

    pub fn attribute(&self, key: &str) -> Option<&any_value::Value> {
        self.span
            .attributes
            .iter()
            .find(|kv| kv.key == key)
            .and_then(|kv| kv.value.as_ref())
            .and_then(|value: &AnyValue| value.value.as_ref())
    }

    pub fn string(&self, key: &str) -> Option<&str> {
        match self.attribute(key)? {
            any_value::Value::StringValue(value) => Some(value),
            _ => None,
        }
    }

    pub fn int(&self, key: &str) -> Option<i64> {
        match self.attribute(key)? {
            any_value::Value::IntValue(value) => Some(*value),
            _ => None,
        }
    }

    /// Every attribute value, as text, to look for what must never be there.
    pub fn attribute_texts(&self) -> Vec<String> {
        self.span
            .attributes
            .iter()
            .filter_map(|kv| kv.value.as_ref()?.value.as_ref())
            .map(|value| format!("{value:?}"))
            .collect()
    }

    pub fn span_id(&self) -> String {
        hex(&self.span.span_id)
    }

    /// The span ids this span links to.
    pub fn linked_span_ids(&self) -> Vec<String> {
        self.span
            .links
            .iter()
            .map(|link| hex(&link.span_id))
            .collect()
    }

    /// The span's status code: `0` unset, `1` ok, `2` error.
    pub fn status_code(&self) -> i32 {
        self.span.status.as_ref().map_or(0, |status| status.code)
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[derive(Default)]
struct StubState {
    scripted: Mutex<VecDeque<Scripted>>,
    requests: Mutex<Vec<ReceivedRequest>>,
    spans: Mutex<Vec<ReceivedSpan>>,
}

/// A running stub collector. It stops when dropped.
pub struct OtlpStub {
    /// The base URL to use as `OTEL_EXPORTER_OTLP_ENDPOINT`.
    pub url: String,
    state: Arc<StubState>,
    _stop: oneshot::Sender<()>,
}

impl OtlpStub {
    pub fn start() -> Self {
        let state = Arc::new(StubState::default());
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (stop, stopped) = oneshot::channel::<()>();

        let app = Router::new().fallback(receive).with_state(state.clone());
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(async move {
                let listener = tokio::net::TcpListener::from_std(listener).unwrap();
                // Dropping the stub ends the runtime, cutting any delayed answer.
                tokio::select! {
                    _ = axum::serve(listener, app) => {}
                    _ = stopped => {}
                }
            });
        });

        OtlpStub {
            url,
            state,
            _stop: stop,
        }
    }

    /// Answers the next exports with these, in order, then with `200`.
    pub fn script(&self, answers: &[Scripted]) {
        self.state.scripted.lock().unwrap().extend(answers);
    }

    /// Every request received so far.
    pub fn requests(&self) -> Vec<ReceivedRequest> {
        self.state.requests.lock().unwrap().clone()
    }

    /// Every span accepted so far (answered with `200`).
    pub fn spans(&self) -> Vec<ReceivedSpan> {
        self.state.spans.lock().unwrap().clone()
    }

    /// Polls until `done` holds for the accepted spans, and returns them.
    /// Panics after `timeout`, showing what was received.
    pub async fn wait_for(
        &self,
        timeout: Duration,
        done: impl Fn(&[ReceivedSpan]) -> bool,
    ) -> Vec<ReceivedSpan> {
        let deadline = Instant::now() + timeout;
        loop {
            let spans = self.spans();
            if done(&spans) {
                return spans;
            }
            if Instant::now() >= deadline {
                panic!(
                    "the collector did not get the expected spans within {timeout:?}; spans: {:?}; requests: {:?}",
                    spans.iter().map(ReceivedSpan::name).collect::<Vec<_>>(),
                    self.requests()
                );
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Waits for a span of trace `trace_id`, and returns it.
    pub async fn span_of_trace(&self, trace_id: &str, timeout: Duration) -> ReceivedSpan {
        self.wait_for(timeout, |spans| {
            spans.iter().any(|span| span.trace_id() == trace_id)
        })
        .await
        .into_iter()
        .find(|span| span.trace_id() == trace_id)
        .unwrap()
    }
}

async fn receive(
    State(state): State<Arc<StubState>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let traces = method == Method::POST && uri.path() == "/v1/traces";

    let scripted = if traces {
        state.scripted.lock().unwrap().pop_front()
    } else {
        None
    };
    let (status, delay) = match (traces, scripted) {
        (false, _) => (StatusCode::NOT_FOUND, Duration::ZERO),
        (true, Some(answer)) => (StatusCode::from_u16(answer.status).unwrap(), answer.delay),
        (true, None) => (StatusCode::OK, Duration::ZERO),
    };

    // Recorded on arrival, so a request still waiting on its delay is seen.
    state.requests.lock().unwrap().push(ReceivedRequest {
        method: method.to_string(),
        path: uri.path().to_string(),
        content_type,
        status: status.as_u16(),
    });
    tokio::time::sleep(delay).await;

    if !status.is_success() {
        return status.into_response();
    }

    let request = match ExportTraceServiceRequest::decode(body) {
        Ok(request) => request,
        Err(err) => return (StatusCode::BAD_REQUEST, err.to_string()).into_response(),
    };
    let mut spans = state.spans.lock().unwrap();
    for resource_spans in request.resource_spans {
        let service_name = resource_spans.resource.as_ref().and_then(|resource| {
            resource
                .attributes
                .iter()
                .find(|kv| kv.key == "service.name")
                .and_then(|kv| kv.value.as_ref())
                .and_then(|value| match value.value.as_ref()? {
                    any_value::Value::StringValue(name) => Some(name.clone()),
                    _ => None,
                })
        });
        for scope_spans in resource_spans.scope_spans {
            spans.extend(scope_spans.spans.into_iter().map(|span| ReceivedSpan {
                service_name: service_name.clone(),
                span,
            }));
        }
    }
    (
        [(header::CONTENT_TYPE, "application/x-protobuf")],
        Vec::<u8>::new(),
    )
        .into_response()
}

/// Export to `endpoint` every 100 ms, with a 1 s timeout.
pub fn export_to(endpoint: &str) -> TraceExportConfig {
    TraceExportConfig {
        endpoint: Some(endpoint.to_string()),
        service_name: "event-management".to_string(),
        timeout: Duration::from_secs(1),
        interval: Duration::from_millis(100),
        max_queue_size: 2048,
        batch_size: 512,
    }
}

/// Three attempts with short waits, so retry tests are fast.
pub fn fast_retry() -> RetryConfig {
    RetryConfig {
        max_attempts: 3,
        base_delay: Duration::from_millis(10),
        max_delay: Duration::from_millis(50),
    }
}
