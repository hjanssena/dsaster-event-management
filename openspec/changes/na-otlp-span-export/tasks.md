# Tasks

Each task is one commit, with the message given. Each task's tests must pass before its commit. The change folder is committed with task 1.1. Database tests need `event-db` running and `TEST_DATABASE_URL` set; Kafka tests need `kafka` and `TEST_KAFKA_BROKERS` (ADR-011).

## 1. Export configuration

- [x] 1.1 Add `TraceExportConfig` to `src/config.rs` (design §1) and read the six variables:
  - `OTEL_EXPORTER_OTLP_ENDPOINT`: an optional `http://` URL with a host, trailing `/` removed, `https://` refused with a TLS message
  - `OTEL_SERVICE_NAME`: not empty
  - `OTEL_EXPORTER_OTLP_TIMEOUT_MS` and `OTEL_TRACES_EXPORT_INTERVAL_MS`
  - `OTEL_TRACES_EXPORT_MAX_QUEUE_SIZE` and `OTEL_TRACES_EXPORT_BATCH_SIZE`, with batch ≤ queue
  - Verify with unit tests in `config.rs`, one per scenario of "Export configuration is validated":
    - "Defaults", added to `unset_variables_use_documented_defaults`
    - "Not an http URL": both values
    - "Zero interval"
    - "Batch larger than the queue"
    - "Empty service name"
  - Also unit-test that a valid endpoint with a path and a trailing `/` is read without the `/`.
  - Document the variables in ADR-006's table (amendment dated today), `.env.example` (commented out, with the Shrine value) and the AGENTS.md variable table.
  - Commit `feat(NA): read and validate the span export variables`.

## 2. Span export

- [x] 2.1 Add the export to the tracer provider and test it against a stub collector.
  - **Crates:**
    - `opentelemetry-otlp` 0.33 with `default-features = false`, `features = ["http-proto", "reqwest-blocking-client", "trace"]`
    - the `internal-logs` feature on `opentelemetry`, `opentelemetry_sdk` and `opentelemetry-otlp`
    - dev-dependencies `opentelemetry-proto` 0.33 (`gen-tonic-messages`, `trace`) and `prost` 0.14
    - Update `Cargo.lock` with `cargo build`.
  - **`src/telemetry.rs`** (design §2, §3):
    - `tracer_provider(&TraceExportConfig, &RetryConfig)` with the sampler, pinned span limits, the empty resource with the service name, and, when an endpoint is set, the exporter (endpoint `/v1/traces`, binary protocol, timeout, retry policy from `RetryConfig`) in a `BatchSpanProcessor` with an explicit `BatchConfig`
    - an exporter build failure logs `ERROR` and continues without a processor
    - `build(log, export, retry, writer) -> (subscriber, Telemetry)`, `init(log, export, retry) -> Telemetry`, and `Telemetry::shutdown`
  - **`main.rs`:** pass `config.trace_export` and `config.retry` to `init`.
  - **`tests/common/logs.rs`:** build through `telemetry::build` with no endpoint. The existing log tests must pass unchanged.
  - **`tests/common/otlp_stub.rs`** (design §6): its own thread and runtime, protobuf decoding, `script`, `spans`, `requests` and `wait_for`.
  - **`tests/trace_export_test.rs`**, one test per scenario:
    - "One request" (path, content type, trace id, `service.name`) and "Endpoint with a trailing slash"
    - "Read with traceparent" (kind, name, parent, attributes, no error status), "Server error" (the `/slow` route through `api::layers`, 503, error status) and "Health check"
    - "New trace" and "Caller did not sample"
    - "Collector unreachable" (`http://127.0.0.1:9`, create an event, 201), "Collector slower than the timeout" (a stub delay above a 200 ms timeout, every response under 200 ms) and "Queue full" (queue 2, batch 1, 20 requests, all answered)
    - "Collector fails once" (scripted `503`, then `200`, with fast retries)
  - **`tests/trace_export_env_test.rs`**, a separate binary with one test: "SDK variables set" and "Endpoint not set" (design §6).
  - **ADR-012 amendment:**
    - export over OTLP/HTTP protobuf, not gRPC
    - the blocking client on the SDK's thread
    - `http://` only
    - the variables, and which SDK variables are ignored, with the headers exception (compression is read but has no effect)
    - pinned span limits
    - retries per ADR-008
    - best-effort export with a bounded queue
    - export failures in the logs through `internal-logs`
  - **AGENTS.md Testing:** `common::otlp_stub` and the export tests.
  - Commit `feat(NA): export spans to Tempo over OTLP/HTTP`.

## 3. Graceful shutdown

- [x] 3.1 Add `api::serve(listener, router, shutdown)` with `with_graceful_shutdown` (design §4).
  - In `main.rs`: `shutdown_signal()` (Ctrl-C or SIGTERM), `api::serve`, then a `shutting down` log and `Telemetry::shutdown` through `spawn_blocking`, with a failed flush logged at `WARN`.
  - Verify with `tests/shutdown_test.rs`: "Request in progress" (a 300 ms `/slow` route, the shutdown triggered mid-request, 200, and `serve` returning after it) and "No request in progress".
  - Add to `tests/trace_export_test.rs`:
    - "Span of the last request": a 60 s interval, a request, then `Telemetry::shutdown` through `spawn_blocking`, and the stub has the span when shutdown returns
    - "Collector unreachable at shutdown": a 300 ms timeout, and shutdown returns in under 1 s
  - **Docs:** ADR-012, the shutdown order and why the job and relay aren't stopped. AGENTS.md: `api::serve` in the layout, and `tests/shutdown_test.rs` in Testing.
  - Commit `feat(NA): shut down gracefully and flush spans before exit`.

## 4. Integration checks

- [x] 4.1 Run `cargo fmt --all -- --check`, `cargo lint` and `cargo test` with `event-db` and `kafka` running and both test variables set. Then:
  - Run `openspec validate na-otlp-span-export --strict`.
  - Check that `openapi.yml` is unchanged, and that only the files in proposal.md (Impact) changed.
  - Run the binary with `OTEL_EXPORTER_OTLP_ENDPOINT` set to a local listener. Send a traced request, then SIGTERM, and confirm in the log that the service flushed and exited with status 0.
  - Run `docker build .` (or `podman build`) and confirm the image still builds with the new crates.
