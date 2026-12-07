//! The OpenTelemetry SDK's own variables have no effect on span export
//! (`observability-traces` spec, ADR-012).
//!
//! This binary sets real process variables, so it holds a single test: nothing
//! else in the process reads the environment while it changes it.

mod common;

use std::time::Duration;

use axum::{Router, body::Body, http::Request, routing::get};
use serde_json::json;

use eventManagement_api::api;
use eventManagement_api::config::{AppConfig, HttpConfig, LogConfig, LogFormat};
use eventManagement_api::telemetry;

use common::logs::LogCapture;
use common::otlp_stub::{OtlpStub, fast_retry};
use common::send;

const TRACE_ID: &str = "4bf92f3577b34da6a3ce929d0e0e4736";
const TRACEPARENT: &str = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";

fn ping_router() -> Router {
    api::layers(
        Router::new().route("/ping", get(|| async { axum::Json(json!({"pong": true})) })),
        &HttpConfig {
            request_timeout: Duration::from_secs(5),
            retry_after_seconds: 2,
            public_base_path: String::new(),
        },
    )
}

fn ping() -> Request<Body> {
    Request::builder()
        .uri("/ping")
        .header("traceparent", TRACEPARENT)
        .body(Body::empty())
        .unwrap()
}

/// `AppConfig` read from the process environment, as `main.rs` reads it, with
/// the two required variables supplied and `OTEL_EXPORTER_OTLP_ENDPOINT` hidden
/// when `with_endpoint` is false.
fn config_from_env(with_endpoint: bool) -> AppConfig {
    AppConfig::from_lookup(|name| match name {
        "DATABASE_URL" => Some("postgres://u:p@localhost/db".to_string()),
        "JWT_SECRET" => Some("trace-export-env-test-secret".to_string()),
        "OTEL_EXPORTER_OTLP_ENDPOINT" if !with_endpoint => None,
        _ => std::env::var(name).ok(),
    })
    .unwrap()
}

fn json_info() -> LogConfig {
    LogConfig {
        format: LogFormat::Json,
        level: "info".to_string(),
    }
}

#[tokio::test]
async fn sdk_variables_do_not_change_the_export() {
    let collector = OtlpStub::start();
    let elsewhere = OtlpStub::start();

    // SAFETY: this is the only test in this binary and it sets the variables
    // before any thread that could read them exists (stubs only listen).
    unsafe {
        for (name, value) in [
            ("OTEL_EXPORTER_OTLP_ENDPOINT", collector.url.as_str()),
            ("OTEL_SERVICE_NAME", "event-management"),
            ("OTEL_TRACES_EXPORT_INTERVAL_MS", "100"),
            ("OTEL_TRACES_SAMPLER", "always_off"),
            ("OTEL_TRACES_SAMPLER_ARG", "0"),
            ("OTEL_SDK_DISABLED", "true"),
            ("OTEL_BSP_SCHEDULE_DELAY", "600000"),
            ("OTEL_BSP_MAX_QUEUE_SIZE", "1"),
            ("OTEL_BSP_MAX_EXPORT_BATCH_SIZE", "1"),
            ("OTEL_RESOURCE_ATTRIBUTES", "service.name=other"),
            ("OTEL_SPAN_ATTRIBUTE_COUNT_LIMIT", "0"),
            ("OTEL_EXPORTER_OTLP_PROTOCOL", "http/json"),
            ("OTEL_EXPORTER_OTLP_TRACES_PROTOCOL", "http/json"),
            ("OTEL_EXPORTER_OTLP_TIMEOUT", "1"),
            ("OTEL_EXPORTER_OTLP_TRACES_TIMEOUT", "1"),
        ] {
            std::env::set_var(name, value);
        }
        std::env::set_var(
            "OTEL_EXPORTER_OTLP_TRACES_ENDPOINT",
            format!("{}/v1/traces", elsewhere.url),
        );
    }

    // SDK variables set: the span reaches our collector, as configured.
    {
        let config = config_from_env(true);
        let (subscriber, telemetry) = telemetry::build(
            &json_info(),
            &config.trace_export,
            &fast_retry(),
            LogCapture::default(),
        );
        let _guard = tracing::subscriber::set_default(subscriber);

        send(&ping_router(), ping()).await;

        let span = collector
            .span_of_trace(TRACE_ID, Duration::from_secs(5))
            .await;
        assert_eq!(span.service_name.as_deref(), Some("event-management"));
        assert_eq!(span.string("http.request.method"), Some("GET"));
        assert_eq!(span.string("http.route"), Some("/ping"));
        assert_eq!(span.int("http.response.status_code"), Some(200));
        assert!(
            collector
                .requests()
                .iter()
                .all(|r| r.content_type.as_deref() == Some("application/x-protobuf"))
        );
        tokio::task::spawn_blocking(move || telemetry.shutdown())
            .await
            .unwrap()
            .unwrap();
    }

    // Endpoint not set: the SDK's endpoint variable does not start an export.
    {
        let config = config_from_env(false);
        assert_eq!(config.trace_export.endpoint, None);
        let logs = LogCapture::default();
        let (subscriber, telemetry) = telemetry::build(
            &json_info(),
            &config.trace_export,
            &fast_retry(),
            logs.clone(),
        );
        let _guard = tracing::subscriber::set_default(subscriber);

        send(&ping_router(), ping()).await;
        tokio::task::spawn_blocking(move || telemetry.shutdown())
            .await
            .unwrap()
            .unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;

        assert_eq!(logs.one("request completed")["trace_id"], TRACE_ID);
    }

    assert!(
        elsewhere.requests().is_empty(),
        "{:?}",
        elsewhere.requests()
    );
}
