# NA: Export spans to Tempo over OTLP (observability 2/6)

GitHub issue #51, the second slice of epic #56. It builds on #50 (#60).

## Why

Since #50, every request runs in a server span that continues Traefik's trace, but the spans are dropped when they end. In Tempo, Traefik's traces stop at Traefik, so there is no Event Service time in a trace, no request rate, error rate or latency per route (`traces_spanmetrics_*`), and no node for us in the service graph.

The service also stops abruptly: `axum::serve` has no graceful shutdown, so a deploy cuts requests in progress. With export, it would also lose the spans still in the queue.

## What Changes

- **Span export over OTLP/HTTP (protobuf).** When `OTEL_EXPORTER_OTLP_ENDPOINT` is set, spans are sent in batches to `<endpoint>/v1/traces`. When it is not set, nothing is exported, and trace ids still propagate as today.
- **New variables, read in `src/config.rs`:**
  - `OTEL_EXPORTER_OTLP_ENDPOINT` (not set)
  - `OTEL_SERVICE_NAME` (`event-management`)
  - `OTEL_EXPORTER_OTLP_TIMEOUT_MS` (10000)
  - `OTEL_TRACES_EXPORT_INTERVAL_MS` (5000)
  - `OTEL_TRACES_EXPORT_MAX_QUEUE_SIZE` (2048)
  - `OTEL_TRACES_EXPORT_BATCH_SIZE` (512)

  The endpoint must be an `http://` URL. Sizes and durations are positive integers, and the batch size must not exceed the queue size. The last two variables are not in the issue: AGENTS.md requires every limit to be a variable.
- **Export retries follow ADR-008.** A failed export is retried with `RETRY_MAX_ATTEMPTS`, `RETRY_BASE_DELAY_MS` and `RETRY_MAX_DELAY_MS`, like every other outgoing call.
- **Explicit settings only.** The OpenTelemetry SDK's own variables have no effect. That covers the sampler, `OTEL_SDK_DISABLED`, the batch processor, resource attributes, span limits, and the per-signal endpoint, timeout and protocol.
  - One exception is read by the exporter crate itself and cannot be turned off: `OTEL_EXPORTER_OTLP_HEADERS`. ADR-012 documents it. (`OTEL_EXPORTER_OTLP_COMPRESSION` is read too, but no compression is compiled in and the exporter ignores one it cannot do.)
- **Sampler `ParentBased(AlwaysOn)`,** unchanged from #50, as Traefik samples at 100%. A caller that did not sample is not exported.
- **The server span is specified and tested.** It covers the name `<METHOD> <route>`, kind server, method, route, status, the parent from `traceparent`, and an error status on 5xx. #50 built it but couldn't test it without an export.
- **No impact on requests.** A collector that is down, slow or failing changes no response and no response time. Spans wait in a bounded queue, and new spans are dropped while it is full.
- **Graceful shutdown on SIGTERM or Ctrl-C.** The server stops accepting connections and lets requests in progress finish. Then the service flushes the spans still queued, waiting at most `OTEL_EXPORTER_OTLP_TIMEOUT_MS`, and exits.
- **Failed exports are logged.** The SDK's internal logs are turned on, so a failed export writes an `ERROR` line through the existing subscriber, filtered by `LOG_LEVEL`.
- **Test helper.** `tests/common/otlp_stub.rs` is a real HTTP collector that decodes OTLP protobuf. It can answer with scripted failures and delays.
- **ADR-012** gets the exporter decisions: HTTP and not gRPC, a blocking client on the SDK's thread, `http://` only, no SDK variables, and graceful shutdown.

## Capabilities

### New Capabilities

- `graceful-shutdown`: what happens when Event Service is asked to stop. It finishes requests in progress, flushes spans within a time limit, and then exits.

### Modified Capabilities

- `observability-traces`: adds span export and its configuration, the server span's content, sampling, independence from the SDK's own variables, export retries, and the rule that export never affects a request.

## Impact

- **Code:**
  - Changed:
    - `src/config.rs`: `TraceExportConfig` and the six variables
    - `src/telemetry.rs`:
      - the exporter, batch processor, resource and explicit span limits
      - `build` returns the subscriber together with a `Telemetry` that owns the provider
      - `Telemetry::shutdown`
    - `src/api/mod.rs`: `serve(listener, router, shutdown)` with graceful shutdown
    - `src/main.rs`: a shutdown signal, then `Telemetry::shutdown` on a blocking thread
    - `src/api/request_trace.rs`: `http.response.status_code` recorded as an integer; a later-recorded `u16` was exported as a string
    - `tests/common/logs.rs`: builds through `telemetry::build`
    - `tests/common/mod.rs`: registers `otlp_stub`
    - `Cargo.toml` and `Cargo.lock`
- **New crates:**
  - `opentelemetry-otlp` 0.33, with default features off and `http-proto`, `reqwest-blocking-client` and `trace` on. It's the OTLP exporter matching our `opentelemetry` 0.33.
    - The issue names `reqwest-client` (async). The crate's docs say not to use an async client with the SDK's default batch processor, which exports on its own thread outside Tokio. So this uses the blocking client, which the crate builds on its own thread.
    - It brings `reqwest` 0.13 alongside our `reqwest` 0.12, so two versions are compiled. TLS is not enabled for it, which is why the endpoint must be `http://`.
  - The `internal-logs` feature of `opentelemetry`, `opentelemetry_sdk` and `opentelemetry-otlp`, so export failures reach our logs.
  - Dev-dependencies `opentelemetry-proto` 0.33 (`gen-tonic-messages`, `trace`) and `prost` 0.14: the stub collector decodes real OTLP requests with them.
- **Tests:**
  - New: `tests/common/otlp_stub.rs`, `tests/trace_export_test.rs`, `tests/trace_export_env_test.rs`, and `tests/shutdown_test.rs`.
  - `tests/trace_export_env_test.rs` sets real `OTEL_*` process variables, so it is a separate test binary with a single test.
  - Unit tests in `src/config.rs`.
- **API:** no change. `openapi.yml` stays as it is.
- **Docs:**
  - ADR-012 amendment
  - the new variables in ADR-006, `.env.example` and AGENTS.md
- **Deployment (malevolent-shrine):** add to `appDefinitions/aura/event-management.yml`:
  - `OTEL_EXPORTER_OTLP_ENDPOINT=http://observability.alloy:4318`
  - `OTEL_SERVICE_NAME=event-management`

  Until then, nothing is exported and the service behaves as with #50, apart from the graceful shutdown.
