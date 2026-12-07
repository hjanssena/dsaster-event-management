# Design

## Context

- **`src/telemetry.rs` (#50).**
  - `tracer_provider()` builds an `SdkTracerProvider` with `ParentBased(AlwaysOn)` and no span processor.
  - `subscriber(log, tracer, writer)` layers the line formatter (filtered by `LOG_LEVEL`) and `tracing-opentelemetry` (spans at `INFO` and up).
  - `init` sets the global default and returns a `Telemetry` that only holds the provider.
  - Tests build the same subscriber with `tests/common/logs.rs`, thread-locally.
- **The server span** (`src/api/request_trace.rs`) already sets:
  - `otel.name = "<METHOD> <route>"` and `otel.kind = "server"`
  - `http.request.method` and `http.route`
  - `http.response.status_code`, plus `otel.status_code = "error"` on a 5xx
  - its parent from `traceparent`

  `/health` uses a `DEBUG` span, which the span layer never traces.
- **`main.rs`** runs `axum::serve(listener, app).await` with no shutdown signal.
- **What the 0.33 crates read from the environment by themselves** (from their source):
  - `opentelemetry_sdk`:
    - `Config::default()` reads `OTEL_TRACES_SAMPLER(_ARG)` and `OTEL_SPAN_{ATTRIBUTE,EVENT,LINK}_COUNT_LIMIT`.
    - `Resource::builder()` reads `OTEL_SERVICE_NAME` and `OTEL_RESOURCE_ATTRIBUTES`.
    - `BatchConfigBuilder::default()` reads `OTEL_BSP_*`.
    - It never reads `OTEL_SDK_DISABLED`.
  - `opentelemetry-otlp`:
    - Endpoint, timeout and protocol fall back to `OTEL_EXPORTER_OTLP(_TRACES)_*` only when they are not set in code.
    - Headers from `OTEL_EXPORTER_OTLP(_TRACES)_HEADERS` are always merged in.
    - Compression falls back to `OTEL_EXPORTER_OTLP(_TRACES)_COMPRESSION` when not set in code, but a compression whose feature is not compiled in is ignored with a warning. With neither `gzip-http` nor `zstd-http`, it has no effect.
- **The default `BatchSpanProcessor`** runs on its own OS thread and calls the exporter with `futures_executor::block_on`.
  - The `opentelemetry-otlp` docs require `reqwest-blocking-client` with it. The crate builds that client on a thread of its own, so building it inside Tokio is safe.
  - The processor drops new spans while its queue is full, and logs that once.
  - It reports a failed export with `otel_error!(name: "BatchSpanProcessor.ExportError")`. That's a `tracing` event when the `internal-logs` feature is on.
- **The exporter's retry policy:**
  - It retries 429, 502, 503, 504 and connection failures. On 429 and 503 it honours `Retry-After`, up to 600 s.
  - Defaults: 3 retries, 100 ms first wait, 1600 ms longest wait, 100 ms jitter.
  - Each attempt is limited by the exporter's timeout.

## Goals / Non-Goals

**Goals:**

- Spans in Tempo under Traefik's traces, with every export setting explicit and read in `src/config.rs`.
- One code path for production and tests: tests build the real exporter, batch processor and subscriber, aimed at a stub collector.
- A shutdown that neither cuts requests nor loses queued spans, with a bounded wait.

**Non-Goals:**

- **Client spans for Venue Service and Kafka spans.** They come in #52 and #53.
- **Metrics.** They come in #54 and #55. The `metrics` features stay off.
- **TLS to the collector.** Shrine's Alloy is plain HTTP inside the platform network (decision 2).
- **Stopping the publish job and the outbox relay gracefully.** They stay as they are and stop when the process exits. Each run is one transaction, so a cut run rolls back and runs again on the next start (ADR-003, ADR-009).

## Decisions

### 1. Configuration: `TraceExportConfig` in `src/config.rs`

| Variable | Default | Rule |
|---|---|---|
| `OTEL_EXPORTER_OTLP_ENDPOINT` | not set | `http://host[:port][/path]`. A trailing `/` is removed. Not set: no export |
| `OTEL_SERVICE_NAME` | `event-management` | not empty |
| `OTEL_EXPORTER_OTLP_TIMEOUT_MS` | `10000` | positive; also the shutdown wait |
| `OTEL_TRACES_EXPORT_INTERVAL_MS` | `5000` | positive |
| `OTEL_TRACES_EXPORT_MAX_QUEUE_SIZE` | `2048` | positive |
| `OTEL_TRACES_EXPORT_BATCH_SIZE` | `512` | positive, at most the queue size |

- The endpoint is checked with `reqwest::Url::parse` (`reqwest` is already a dependency): the scheme must be `http` and there must be a host. An `https://` URL is refused with a message that TLS is not supported.
- The two size variables are not in the issue. AGENTS.md requires every limit to be a variable, and without them `OTEL_BSP_MAX_QUEUE_SIZE` and `OTEL_BSP_MAX_EXPORT_BATCH_SIZE` would set them.
- `OTEL_EXPORTER_OTLP_ENDPOINT` and `OTEL_SERVICE_NAME` share their names with the SDK's variables on purpose, since the platform and the issue use those names. Here they are read only by `config.rs`, and passed to the SDK in code.

### 2. Exporter, processor and provider (`src/telemetry.rs`)

The tracer provider is built in a `tracer_provider(&TraceExportConfig, &RetryConfig)` function:

- **Sampler:** `with_sampler(ParentBased(AlwaysOn))`. This overrides `OTEL_TRACES_SAMPLER`.
- **Span limits:** `with_span_limits(SpanLimits::default())`. This pins the SDK's defaults (128 attributes, events and links) and overrides `OTEL_SPAN_*_LIMIT`.
  - These are internal guards of the SDK, not operational settings, so they are not variables. ADR-012 says so.
- **Resource:** `with_resource(Resource::builder_empty().with_service_name(name).build())`. This replaces the default resource, which would read `OTEL_RESOURCE_ATTRIBUTES`.
- **Exporter and processor:** only when the endpoint is set.
  - Exporter: `SpanExporter::builder().with_http()`, with:
    - `.with_endpoint(format!("{endpoint}/v1/traces"))`. In code, the endpoint is used as given, so the path is added here.
    - `.with_protocol(Protocol::HttpBinary)`
    - `.with_timeout(OTEL_EXPORTER_OTLP_TIMEOUT_MS)`
    - `.with_retry_policy(..)` from `RetryConfig`: `max_retries = RETRY_MAX_ATTEMPTS - 1`, `initial_delay = RETRY_BASE_DELAY_MS`, `max_delay = RETRY_MAX_DELAY_MS`, and `max_jitter = RETRY_BASE_DELAY_MS`. The exporter can't do the full jitter ADR-008 uses, so this keeps the jitter in the same order as the first wait.
  - Processor: `BatchSpanProcessor::builder(exporter)` with a `BatchConfigBuilder` whose `scheduled_delay`, `max_queue_size` and `max_export_batch_size` are all set from our variables. Setting all three makes the `OTEL_BSP_*` values it read irrelevant.
- **If building the exporter fails:** the provider is built without a processor and an `ERROR` line names the cause, so the service still starts. The endpoint is already validated, so this only happens on an internal failure, such as the HTTP client not being built.

*Why HTTP and not gRPC:* the issue and Alloy's `:4318` receiver use OTLP/HTTP. gRPC would bring in `tonic`.

*Why the blocking client:* see Context. The async `reqwest-client` named in the issue would run without a Tokio reactor on the processor's thread, which the crate's docs warn against. The alternative, the experimental Tokio batch processor (`rt-tokio`), is behind an experimental feature.

*Why only `http://`:* `opentelemetry-otlp` 0.33 uses `reqwest` 0.13 with its default features off. HTTPS needs its `rustls` feature, which builds `aws-lc-rs` from C, or a hand-installed crypto provider. Shrine's collector is plain HTTP, so TLS can come with a later ticket that needs it.

### 3. `build`, `init` and `Telemetry`

- **`telemetry::build(log, export, retry, make_writer) -> (impl Subscriber, Telemetry)`** builds the provider (decision 2) and the subscriber, which is unchanged from #50. `Telemetry` owns the provider.
- **`telemetry::init(log, export, retry) -> Telemetry`** calls `build` with stdout and sets the global default.
- **`Telemetry::shutdown(self) -> Result<(), String>`** calls `provider.shutdown_with_timeout(OTEL_EXPORTER_OTLP_TIMEOUT_MS)`. That flushes the queue and stops the processor's thread.
  - It blocks, and it may wait for a collector that the same runtime serves, as in the tests. So `main.rs` calls it through `tokio::task::spawn_blocking`.
  - Dropping `Telemetry` shuts down the same way. Otherwise the last reference to the provider would shut it down with the SDK's fixed 5 s wait.
- **`tests/common/logs.rs`** switches to `build` with no endpoint, so the log tests keep using the production code path.

### 4. Graceful shutdown (`src/api/mod.rs`, `src/main.rs`)

- **`api::serve(listener, router, shutdown: impl Future<Output = ()>)`** wraps `axum::serve(..).with_graceful_shutdown(shutdown)`.
  - When `shutdown` completes, axum stops accepting connections and waits for the requests in progress. Those are bounded by `HTTP_REQUEST_TIMEOUT_MS` through the request guard.
  - Tests drive it with a `oneshot` channel.
- **`main.rs`:**
  - `shutdown_signal()` waits for `tokio::signal::ctrl_c()` or, on Unix, `SIGTERM`.
  - After `api::serve` returns, it logs `shutting down`, runs `spawn_blocking(move || telemetry.shutdown())`, and logs a failed flush at `WARN`.
  - The publish job and the relay are not stopped (Non-Goals).

### 5. Failed exports in the logs

`opentelemetry`, `opentelemetry_sdk` and `opentelemetry-otlp` get the `internal-logs` feature (the exporter's log macro checks the feature of the crate that expands it). The SDK then writes its diagnostics as `tracing` events under targets `opentelemetry_sdk` and `opentelemetry-otlp`, through our subscriber and filtered by `LOG_LEVEL`. At `info`, a failed export becomes a `WARN` line from the exporter (`name: Export.Failed.Exhausted`) and an `ERROR` line from the processor (`name: BatchSpanProcessor.ExportError`, `error`), and a full queue becomes one `WARN` line.

These events are emitted on the processor's thread, outside any span, so they carry no trace id and can't feed back into an export. They are not part of the spec: a thread-local test subscriber can't see that thread, and the wording belongs to the SDK.

### 6. Tests

- **`tests/common/otlp_stub.rs`.**
  - `OtlpStub::start()` runs an Axum server on `127.0.0.1:0` on **its own thread and Tokio runtime**. So a blocking flush on the test's thread, or the processor's thread, never waits on the test's runtime.
  - `POST /v1/traces` records the path and `Content-Type`, and decodes the body as `ExportTraceServiceRequest` with `prost`.
  - `script(&[Scripted])` gives a status or a delay for the next exports, as `VenueStub` does.
  - Reading helpers:
    - `spans()`: each span with its resource `service.name`
    - `wait_for(predicate, timeout)`: polls
    - `requests()`: the path and content type of each request
- **`tests/trace_export_test.rs`** builds `telemetry::build` with the stub's endpoint and a short interval (100 ms), installs it with `set_default`, and drives the real router (`common::app`, `api::layers` for `/slow`). It has one test per scenario of the `observability-traces` delta, plus the `graceful-shutdown` flush scenarios, which call `Telemetry::shutdown` through `spawn_blocking`.
- **`tests/trace_export_env_test.rs`** is a separate binary with one test.
  - It sets the SDK variables of "SDK variables set" with `unsafe { std::env::set_var }` before building anything, and checks that the stub still gets the span as configured.
  - It also checks "Endpoint not set" with `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT` pointing at a second stub.
  - Being alone in its binary, nothing else reads the environment while it changes it.
- **`tests/shutdown_test.rs`** runs `api::serve` on a real listener with a `/slow` route (300 ms) wrapped by `api::layers`. It starts a request, triggers the `oneshot`, and checks that the request gets `200` and `serve` returns after it. The idle case checks that `serve` returns at once.
- **Unit tests in `config.rs`** cover the defaults, valid and invalid values, and batch over queue.

## Risks / Trade-offs

- **Two `reqwest` versions (0.12 ours, 0.13 the exporter's)** mean a longer clean build and a bigger binary, but no TLS stack is added. → Moving the Venue client to 0.13 can be its own ticket.
- **`OTEL_EXPORTER_OTLP_HEADERS` still has an effect** (Context). → ADR-012 lists it as the exception.
- **A collector that is down costs a blocked processor thread, not requests.** The exporter stops retrying once `OTEL_EXPORTER_OTLP_TIMEOUT_MS` has passed since the first attempt, so each export takes at most about twice that timeout. Meanwhile spans fill the queue and new ones are dropped. → This is intended: telemetry is best effort. The queue size bounds memory, and the `WARN` line tells operators.
- **Shutdown can lose spans** when the collector is slower than `OTEL_EXPORTER_OTLP_TIMEOUT_MS`. → The wait is bounded on purpose, so a deploy is never held up by observability.
- **`unsafe { set_var }` in a test.** → It is confined to a single-test binary, before any provider or thread exists.
- **The `internal-logs` events could be noisy at `debug`.** → They are filtered by `LOG_LEVEL` like any target, and at the default `info` only warnings and errors show.

## Migration Plan

1. Merge and release.
2. In malevolent-shrine, set `OTEL_EXPORTER_OTLP_ENDPOINT=http://observability.alloy:4318` and `OTEL_SERVICE_NAME=event-management` in `appDefinitions/aura/event-management.yml`, then `shrine bump application event-management`.
3. In Grafana:
   - Explore Tempo for a request through `/aura`. Its trace should show Traefik's span with our `GET /api/v1/events…` span as a child.
   - `traces_spanmetrics_calls_total{service="event-management"}` should appear.
4. Rollback: unset the endpoint, which stops export with no other change, or pin the previous image.
