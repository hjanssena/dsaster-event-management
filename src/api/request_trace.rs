//! The server span and the request logs of every request (ADR-012).
//!
//! Each request runs in a server span that continues the trace of a valid W3C
//! `traceparent` (Traefik sends one) or starts a new trace. Inside it, the
//! request writes `request received` and `request completed`.
//!
//! Only `traceparent`/`tracestate` are read from the request. No other header,
//! the path, the query string or a body is ever logged, so the `Authorization`
//! header cannot reach a line.

use std::time::Instant;

use axum::{
    extract::{MatchedPath, Request},
    middleware::Next,
    response::Response,
};
use opentelemetry::propagation::TextMapPropagator;
use opentelemetry_http::HeaderExtractor;
use tracing::{Instrument, Span, debug, debug_span, error, field::Empty, info, info_span};
use tracing_opentelemetry::OpenTelemetrySpanExt;

use crate::telemetry;

/// The platform's health check: logged at `DEBUG` and not traced, so health
/// checks write nothing at the default level.
const HEALTH_ROUTE: &str = "/health";

/// Axum middleware: wraps the request in its server span and logs it.
pub async fn request_trace(request: Request, next: Next) -> Response {
    let method = request.method().as_str().to_owned();
    let route = request
        .extensions()
        .get::<MatchedPath>()
        .map(|path| path.as_str().to_owned());
    let health = route.as_deref() == Some(HEALTH_ROUTE);
    let name = match &route {
        Some(route) => format!("{method} {route}"),
        None => method.clone(),
    };

    // Spans below INFO are never traced (`telemetry::subscriber`).
    let span = if health {
        debug_span!(
            "request",
            otel.name = %name,
            otel.kind = "server",
            http.request.method = %method,
            http.route = route.as_deref(),
            http.response.status_code = Empty,
            otel.status_code = Empty,
        )
    } else {
        info_span!(
            "request",
            otel.name = %name,
            otel.kind = "server",
            http.request.method = %method,
            http.route = route.as_deref(),
            http.response.status_code = Empty,
            otel.status_code = Empty,
        )
    };

    // An absent or invalid `traceparent` gives an empty context, and the span
    // starts a new trace. A span that is not traced (health) refuses a parent.
    let parent = telemetry::propagator().extract(&HeaderExtractor(request.headers()));
    let _ = span.set_parent(parent);

    async move {
        let route = route.as_deref();
        if health {
            debug!(method = %method, route, "request received");
        } else {
            info!(method = %method, route, "request received");
        }

        let started = Instant::now();
        let response = next.run(request).await;
        let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let status = response.status();

        let span = Span::current();
        // An i64, so the exported attribute is an integer as the HTTP semantic
        // conventions require; a later-recorded u16 is exported as a string.
        span.record("http.response.status_code", i64::from(status.as_u16()));
        if status.is_server_error() {
            span.record("otel.status_code", "error");
        }

        let status = status.as_u16();
        if health {
            debug!(status, duration_ms, "request completed");
        } else if (500..600).contains(&status) {
            error!(status, duration_ms, "request completed");
        } else {
            info!(status, duration_ms, "request completed");
        }
        response
    }
    .instrument(span)
    .await
}
