# Design

## Context

- **Logging today.** `main.rs` installs `FmtSubscriber` with a fixed `INFO` maximum, before `AppConfig::from_env()`. Every crate's `tracing` events go to stdout as plain text.
- **SQL statement logs.** SeaORM passes `sqlx_logging_level = Info` to sqlx, and sqlx logs each statement through `tracing` under the target `sqlx::query`. This change leaves that as it is. Statements are logged as SQL text with `$n` placeholders, never with their bound values. SeaORM's `debug-print` feature, which would print values, is off.
- **Request tracing today.** `api::build_router` wraps the routes in the request guard (`api::middleware::apply`), then in tower-http's `TraceLayer::new_for_http()`, then in `CorsLayer`. Every layer is added with `Router::layer`, so each runs after routing and can read `MatchedPath`.
- **The `/health` handler** touches neither the database nor any other service.
- **Tests** run on `#[tokio::test]`, a current-thread runtime. A thread-local subscriber (`tracing::subscriber::set_default`) therefore sees everything a test does, including the code it drives through `oneshot`. The `/slow` timeout tests in `foundation_test.rs` wrap test-only routes with `middleware::apply`.
- **Crate versions.** `tracing-opentelemetry` 0.34 needs `opentelemetry` 0.33. By default it activates a span's OpenTelemetry context while the span is entered ("context activation"), so `opentelemetry::Context::current()` returns the active span's ids from any code, including a formatter.

## Goals / Non-Goals

**Goals:**

- One subscriber, built by one function, used by `main.rs` and by the tests, so the tests check the production format and filters.
- Trace ids that the next slices can export (#51) and propagate (#52, #53) without changing how logs get them.

**Non-Goals:**

- **Exporting spans.** That is #51. The tracer provider has no span processor, so spans are dropped when they end.
- **Server span attributes and error status.** The span records the method, the route template, the status and an error status on `5xx` now, but they are only visible once spans are exported, so #51 specifies and tests them.
- **Venue Service and Kafka trace context** (#52, #53). Background loops (publish job, relay) keep logging outside any span until #53 gives them root spans.
- **Changing what other crates log, or at which level.** SQL statements stay at `INFO`. An operator who finds them noisy can set `LOG_LEVEL=info,sqlx=warn`.
- **Forwarding `log`-crate records.** Lines that crates such as `rdkafka` write with the `log` crate stay dropped, as today. The relay already logs its own failures through `tracing`.
- **Translating the existing Spanish startup messages.** They may stay as they are (AGENTS.md).

## Decisions

### 1. Configuration: `LogConfig` in `src/config.rs`

`AppConfig` gets `log: LogConfig { format: LogFormat, level: String }`:

- `LogFormat` is `Json` (default) or `Text`. It is parsed without regard to case.
- `level` holds `LOG_LEVEL` as given (default `info`).

`config.rs` validates `LOG_LEVEL` by parsing it with `EnvFilter::builder().parse(..)`, the same call `telemetry` uses later. So exactly the strings that build a filter pass. An empty value is refused first, as for the other string variables. Problems go into the existing `Reader::problems`, so one refusal names every invalid variable.

Values that `EnvFilter` accepts are accepted, including ones that are probably typos. A bare word such as `verbose` is read as a target name: it enables every level for a target called `verbose` and turns everything else off, `ERROR` included. This matches how `RUST_LOG` behaves, and ADR-012 documents it.

*Alternative:* a stricter grammar of our own (only `level` or `target=level`) that refuses `verbose`. Rejected to keep the full directive syntax the issue asks for, span and field filters included.

`main.rs` reads the configuration **before** installing the subscriber. A refusal is still printed with `eprintln!` as plain text, because no logging exists at that point.

### 2. One subscriber with two per-layer filters (`src/telemetry.rs`)

```text
Registry
 ├─ OpenTelemetryLayer(tracer)          filter: spans at INFO and above (fixed)
 └─ fmt layer (JSON or text) → writer   filter: EnvFilter from LOG_LEVEL
```

- `telemetry::subscriber(&LogConfig, tracer, make_writer) -> impl Subscriber + Send + Sync` builds it.
- `telemetry::init(&LogConfig) -> Telemetry` builds the tracer provider, sets the subscriber as the global default with stdout as the writer, and returns a value that owns the provider.
  - `main.rs` keeps that value for the life of the process.
  - #51 adds the exporter and `shutdown` to `Telemetry`.
- The `EnvFilter` is built from `LogConfig.level` with `EnvFilter::builder().parse(..)`, never `from_default_env`, so `RUST_LOG` has no effect.

*Why per-layer filters:* with one global filter, `LOG_LEVEL=warn` would also turn off the `INFO` request spans. Requests would then have no trace id, and with #51 no exported span. Spans are traced from `INFO` up whatever `LOG_LEVEL` is. Spans below `INFO` are never traced, and `/health` uses that (decision 5).

*Alternative:* a single `EnvFilter` on the whole registry, which is simpler. Rejected because it ties traces to log verbosity (spec `observability-traces`, "Log level does not decide the trace").

### 3. Tracer provider and propagation

- `SdkTracerProvider` with the sampler set explicitly to `ParentBased(AlwaysOn)` and the default random id generator, and no span processor yet. The layer gets a tracer from it named `event-management`.
- Incoming context is read with an `opentelemetry_sdk::propagation::TraceContextPropagator` instance and `opentelemetry_http::HeaderExtractor` over the request's `HeaderMap`.
  - It is **not** installed as the global propagator, so the code does not depend on process-wide state that tests could race on. #52 and #53 reuse the same instance through a small `telemetry::propagator()` helper.
- A missing or invalid `traceparent` yields an empty context. The span then becomes a root, and the SDK gives it a new trace id.
- A valid `traceparent` with flags `00` gives a non-recording span. That span still has the caller's trace id and a span id of its own, so the lines are still correlated.

### 4. The JSON line format (a `FormatEvent` in `src/telemetry.rs`)

For JSON, a custom `FormatEvent` builds a `serde_json::Map` and writes it with `serde_json::to_writer` followed by `\n`. serde_json escapes control characters, so a message with line breaks stays on one line.

- **`timestamp`:** `chrono::Utc::now().to_rfc3339_opts(SecondsFormat::Micros, true)`, for example `2026-12-02T12:35:43.123456Z`.
- **`level`:** upper case, such as `INFO`.
- **`target`, `message`:** as recorded.
- **Fields:** each event field is a top-level key, keeping its JSON type (integers, floats, booleans and strings; `Debug` values as strings).
  - A field whose name is reserved (`timestamp`, `level`, `target`, `message`, `trace_id`, `span_id`) is written as `field.<name>`, so it can never override the line's own keys.
- **`trace_id`, `span_id`:** taken from `opentelemetry::Context::current().span().span_context()` when it is valid, as lowercase hex. Otherwise both keys are left out.
- **Span fields:** not copied into lines. The request lines carry what they need explicitly, and the lines stay short for Loki.

For `LOG_FORMAT=text`, `tracing_subscriber::fmt`'s default readable format is used unchanged.

*Alternatives:*

- **`tracing-subscriber`'s `json` feature.** It nests span data under `span`/`spans` and cannot add the OpenTelemetry ids as top-level keys, which Loki's derived field and `| json` need. Not used, so that feature is not added.
- **Reading `OtelData` from span extensions.** Its fields are private in 0.34, and locking extensions inside a formatter can deadlock. Context activation gives the same ids through a public API.
- **Recording `trace_id` as a span field.** It would only appear on lines inside our own span, nested, and not on lines inside child spans.

### 5. Request span and request logs (`src/api/request_trace.rs`)

An `axum::middleware::from_fn` middleware replaces `TraceLayer`. For each request it:

1. Reads the route template from `MatchedPath`. It is absent for an unmatched route.
2. Extracts the parent context from the headers (decision 3).
3. Creates the server span:
   - The span is `info_span!`. For `/health` it is `debug_span!`, which the OpenTelemetry layer never traces and the default filter drops.
   - Fields: `otel.name = "<METHOD> <route>"` (just the method when unmatched), `otel.kind = "server"`, `http.request.method`, `http.route`, and empty `http.response.status_code` and `otel.status_code`.
   - The parent is set with `OpenTelemetrySpanExt::set_parent`.
4. Inside the span, it logs `request received` (`method`, `route`), runs the inner service instrumented with the span, and then:
   - records the status, plus `otel.status_code = "error"` for a `5xx`
   - logs `request completed` (`status`, `duration_ms` as an integer from `Instant`) at `INFO`, `ERROR` for a `5xx`, or `DEBUG` for `/health`

Because `tracing` macros take a constant level, the middleware picks the macro with a `match` on the outcome.

The middleware never touches headers other than `traceparent`/`tracestate`, nor the path, query or body. So the `Authorization` header and bodies cannot reach a line.

**Layer order.** `build_router` becomes `routes` → request guard → `request_trace` → `CorsLayer`, with the request guard innermost. `request_trace` wraps the guard, so it sees the guard's `503` on a timeout and logs it at `ERROR`. The layers move into `pub fn api::layers(router, &HttpConfig)`. `build_router` and the tests use it, the way `middleware::apply` is used today, so a test can wrap a `/slow` route in exactly the production stack.

*Alternative:* configuring `TraceLayer` with `make_span_with`, `on_request` and `on_response`. It is possible, but the level depends on both the route and the status, and the parent context must be set when the span is made. A ~60-line middleware is easier to read than four closures. `tower-http`'s `trace` feature stays, since nothing else needs removing.

### 6. Tests

- **`tests/common/logs.rs`.**
  - `LogCapture` is a `MakeWriter` into an `Arc<Mutex<Vec<u8>>>`.
  - `capture(LogConfig) -> (LogCapture, DefaultGuard)` builds `telemetry::subscriber` with a fresh tracer provider and sets it as the thread's default.
  - `LogCapture::lines() -> Vec<serde_json::Value>` parses each line, and `with_message(&str)` finds lines by message.
  - Each test owns its subscriber, so parallel tests do not see each other's lines.
- **`tests/observability_test.rs`** drives the real router (`common::app`, `common::create_request`) on a test database and checks the captured lines, one test per scenario. A `/slow` route is wrapped with `api::layers` and a 150 ms timeout to check the `ERROR` line.
- **Unit tests:**
  - `config.rs`: `LOG_FORMAT` and `LOG_LEVEL` defaults, valid and invalid values, several problems named together, and `RUST_LOG` ignored
  - `telemetry.rs`: formatter output for fields, reserved names, quotes and line breaks, and the text format

## Risks / Trade-offs

- **SQL statements stay at `INFO`, so Loki gets several lines a second from the relay's polling alone.** Each line now carries its request's `trace_id` when written inside one, which helps reading a request. → If the volume is a problem, set `LOG_LEVEL=info,sqlx=warn` in Shrine. Changing SeaORM's statement level can be its own ticket.
- **A typo in `LOG_LEVEL` can be accepted.** `verbose` is a valid target directive and leaves the service writing no lines at all. → ADR-012 and `.env.example` give the syntax with examples. The refusal still catches unknown levels after `=` and malformed directives.

- **Context activation behaves differently than expected.** For example, the ids might be missing in a line inside a nested span, or across an `.await`. → The tests check lines written by the middleware and by a service (`warn!` from a handler path) inside the request. If activation is not reliable, the formatter falls back to walking the span scope with `FmtContext::lookup_current`, and the spec does not change.
- **Output switches from text to JSON (BREAKING).** Anyone grepping today's text lines in Loki must switch to `| json`. → No alert or dashboard reads them yet (the platform follow-ups in #56 come later). Locally, `LOG_FORMAT=text` restores readable lines.
- **Per-request span cost even at a quiet level.** The span is created and given ids at `LOG_LEVEL=warn` too. → This is a few allocations per request and the price of traces that don't depend on the log level. Health checks skip it.
- **Thread-local capture misses lines from other threads.** For example, a `tokio::spawn` on a multi-thread runtime. → All tests use the current-thread runtime, and the router work runs on the test's own task. A test that needs a spawned task must use `#[tokio::test(flavor = "current_thread")]`, which is the default.
- **Synchronous stdout writes.** Same as today: one `write` per line, no background writer. `tracing-appender`'s non-blocking writer would add a crate and can lose lines on a crash. Not needed at this volume.

## Migration Plan

1. Merge and release as usual. On Shrine, no variable is needed: the defaults (`json`, `info`) are the intended production settings.
2. After deploy, check in Grafana Explore that `{container=~".*event-management.*"} | json` parses and that a request's `trace_id` matches Traefik's `TraceId` for the same request.
3. Optional (malevolent-shrine): add the Loki derived field `"trace_id":"(\w+)"` that links to Tempo.
4. Rollback: pin the previous image. No data or schema changes.
