# NA: JSON logs with Traefik's trace id for Loki (observability 1/6)

GitHub issue #50, the first slice of epic #56.

## Why

On Shrine, Traefik starts a trace for every request and forwards a W3C `traceparent` header, and Alloy ships every container's stdout to Loki. Event Service ignores the header and logs plain text at a fixed `INFO`, with no trace id. From a Traefik trace in Grafana there is no way to find our log lines, and no line says which request was received or how it ended.

This slice gives every later slice (#51 span export, #52 Venue Service calls, #53 Kafka) its trace context and its log format.

## What Changes

- **JSON logs on stdout.** One JSON object per line: `timestamp` (RFC 3339, UTC), `level`, `target`, `message`, and the event's fields at the top level. `LOG_FORMAT=text` gives readable lines for local runs. **BREAKING** for anyone reading the plain-text lines: the default output changes from text to JSON.
- **`LOG_LEVEL`.** A `tracing` filter directive, the syntax `RUST_LOG` uses, such as `info` or `info,eventManagement_api=debug` (default `info`). `RUST_LOG` itself has no effect. An invalid `LOG_FORMAT` or `LOG_LEVEL` stops the start and names the variable, together with every other invalid variable.
- **A server span per request.** It records the method, the route template and the status, and a `5xx` marks it as an error.
  - It continues the trace when `traceparent` (and `tracestate`) is valid. Otherwise it starts a new trace.
  - Nothing is exported yet; the spans only provide the ids. #51 adds the exporter.
- **Trace ids in logs.** A line written inside a span carries `trace_id` and `span_id`. A line written outside any span has neither.
- **Request logs.**
  - Each request writes `request received` (method, route) and `request completed` (status, `duration_ms`).
  - A completed request is logged at `INFO`, or at `ERROR` for a `5xx`, including one cut at `HTTP_REQUEST_TIMEOUT_MS`.
  - `/health` is logged at `DEBUG` and gets no span at the default level.
  - These replace tower-http's `TraceLayer`.
- **No secrets in logs.** Never the `Authorization` header, a token, `JWT_SECRET` or a request or response body.
- **ADR-012 is started**, covering:
  - logs go to stdout and not over OTLP
  - `tracing` stays the logging API
  - the log format
  - `LOG_LEVEL` filters log lines only, never which spans exist

## Capabilities

### New Capabilities

- `observability-logs`: what Event Service writes to stdout. It covers the line format, the level filter and its configuration, the request logs and their levels, and the rule that secrets are never logged.
- `observability-traces`: the trace context of the work Event Service does. In this slice that means the server span of each request, continuing or starting a trace, and the trace ids in log lines. #51 to #53 extend it with export, client spans and Kafka.

### Modified Capabilities

None. `service-configuration` already requires that every documented variable is read with its default and that invalid values are all named. `LOG_FORMAT` and `LOG_LEVEL` follow that requirement; their own rules are in `observability-logs`.

## Impact

- **Code:**
  - New:
    - `src/telemetry.rs`: the subscriber, the JSON line format and a tracer provider without an exporter
    - `src/api/request_trace.rs`: the request span and the request logs
  - Changed:
    - `src/config.rs`: `LogConfig`, `LOG_FORMAT` and `LOG_LEVEL`
    - `src/main.rs`: reads the configuration before logging starts, then calls `telemetry::init`
    - `src/api/mod.rs`: `request_trace` replaces `TraceLayer`; the layers become reusable for test-only routes
    - `Cargo.toml` and `Cargo.lock`
- **New crates.** The versions are compatible with each other.
  - `opentelemetry` 0.33: the trace context API (`Context`, `SpanContext`, the `TextMapPropagator` trait).
  - `opentelemetry_sdk` 0.33: generates the trace and span ids, and samples (`ParentBased(AlwaysOn)`). The API crate alone produces only invalid ids. #51 adds its exporter to the same provider.
  - `tracing-opentelemetry` 0.34: turns `tracing` spans into OpenTelemetry spans, so the existing `tracing` calls keep working and every line inside a span can find its trace.
  - `opentelemetry-http` 0.33: reads `traceparent`/`tracestate` from Axum's `HeaderMap`. #52 uses it to write them to Venue Service requests.
  - The issue also lists the `json` feature of `tracing-subscriber`. It is **not** needed: that formatter cannot add the OpenTelemetry trace ids at the top level, so the line format is written with `serde_json`, which the service already uses.
- **Tests:**
  - New: `tests/common/logs.rs` (captures the lines of the production subscriber) and `tests/observability_test.rs`.
  - Unit tests in `src/config.rs` and `src/telemetry.rs`.
- **API:** no change. `openapi.yml` stays as it is.
- **Docs:**
  - ADR-012 in `docs/event-propagation/adrs-event-propagation.md`
  - `LOG_FORMAT` and `LOG_LEVEL` in ADR-006, `.env.example` and AGENTS.md (variables, layout, testing)
- **Deployment (outside this repo):**
  - Nothing is required: Shrine's defaults (JSON, `info`) are the right ones.
  - Optional: a Loki derived field for `"trace_id":"(\w+)"` in malevolent-shrine, so our lines link to their trace in Tempo the way Traefik's `"TraceId"` lines do.
