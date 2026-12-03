# Tasks

Each task is one commit, with the message given. Each task's tests must pass before its commit. The change folder is committed with task 1.1. Database tests need `event-db` running and `TEST_DATABASE_URL` set (ADR-011).

## 1. Log configuration

- [x] 1.1 Add `LogFormat` and `LogConfig` to `src/config.rs`, read `LOG_FORMAT` (default `json`, either case) and `LOG_LEVEL` (default `info`), and validate `LOG_LEVEL` by parsing it as an `EnvFilter` directive, refusing an empty value (design §1). Problems go into `Reader::problems`.
  - Verify with unit tests in `config.rs`, one per `observability-logs` scenario:
    - "Unknown format": `LOG_FORMAT=xml`
    - "Unknown level for a target": `LOG_LEVEL=info,sqlx=loud`
    - "Malformed directive": `LOG_LEVEL=[`
    - "Empty level"
    - "Several invalid variables"
  - Also unit-test:
    - the defaults in `unset_variables_use_documented_defaults`
    - `LOG_FORMAT=TEXT` and `LOG_LEVEL=warn,eventManagement_api=debug` are accepted
    - `RUST_LOG=trace` leaves the level at `info` (part of "RUST_LOG ignored")
  - Document both variables:
    - in ADR-006's table, plus an amendment dated today
    - in `.env.example`
    - in the AGENTS.md variable table
  - Commit `feat(NA): read and validate LOG_FORMAT and LOG_LEVEL`.

## 2. JSON logs with trace ids

- [x] 2.1 Add the tracing crates and build the subscriber, then use it in `main.rs`.
  - **Crates:** `opentelemetry` 0.33, `opentelemetry_sdk` 0.33, `tracing-opentelemetry` 0.34 and `opentelemetry-http` 0.33. Run `cargo build` to update `Cargo.lock`, never by hand.
  - **`src/telemetry.rs`** (design §2–§4):
    - `subscriber`, `init` and `Telemetry`
    - the tracer provider with `ParentBased(AlwaysOn)` and no processor
    - `propagator()`
    - the JSON `FormatEvent`
    - the text format
  - **`main.rs`:** read the configuration first, then `telemetry::init`, and keep the returned `Telemetry`. Remove `FmtSubscriber`.
  - **`tests/common/logs.rs`:** `LogCapture`, `capture`, `lines` and `with_message` (design §6).
  - **Unit tests in `telemetry.rs`**, covering these `observability-logs` scenarios:
    - "A record with fields"
    - "Message with quotes and line breaks"
    - a reserved field name written as `field.<name>`
    - "Text format"
  - **Tests in `tests/observability_test.rs`:**
    - `observability-logs`: "Default level", "Level per target", and the subscriber half of "RUST_LOG ignored", with `RUST_LOG=trace` set in the test's lookup and a `DEBUG` record not written
    - `observability-traces`: "Line outside a span"
  - **Docs:** start ADR-012 in `docs/event-propagation/adrs-event-propagation.md` with Context, Decision, Consequences and Alternatives covering:
    - logs on stdout as JSON, not over OTLP
    - `tracing` stays the API
    - the line format and its reserved keys
    - `LOG_LEVEL` filters lines, not spans
    - `LOG_LEVEL` uses the `RUST_LOG` directive syntax, with examples and the bare-word-is-a-target caveat
  - **AGENTS.md:** add `telemetry.rs` to the layout and `LOG_FORMAT=text` to Commands for local runs.
  - Commit `feat(NA): write JSON logs to stdout with the trace ids of their span`.

## 3. Request span and request logs

- [x] 3.1 Add `src/api/request_trace.rs` (design §5) and `pub fn api::layers(router, &HttpConfig)`, which applies the request guard, `request_trace` and `CorsLayer` in that order.
  - `build_router` uses `layers` and no longer uses `TraceLayer`.
  - Verify with `tests/observability_test.rs`, one test per scenario:
    - `observability-traces`:
      - "Request from Traefik"
      - "Caller did not sample the trace"
      - "No traceparent"
      - "Invalid traceparent": same status and body as without the header
      - "Line written by a handler": a request whose handler logs, such as a `404` on an unknown event id, which `AppError` does not log, so use a venue save with a `VenueStub` answering `503`, which logs `WARN` in `venue_client`
      - "Requests at a quiet level"
    - `observability-logs`:
      - "Event read"
      - "Unknown route"
      - "Client error"
      - "Request cut at the timeout": a `/slow` route wrapped with `api::layers` and a 150 ms timeout
      - "Health check at the default level"
      - "Health check at DEBUG"
      - "Authenticated request at the most detailed level": `LOG_LEVEL=trace`, create an event with `common::create_request`, and check that no line contains the token, the test `JWT_SECRET` or the event name
  - The existing tests, including `foundation_test.rs`'s timeout tests, must pass unchanged.
  - **Docs:**
    - ADR-012: the trace context decisions (W3C `traceparent`/`tracestate` from Traefik, `ParentBased(AlwaysOn)`, a local propagator, `/health` not traced, request log levels)
    - AGENTS.md: `request_trace.rs` in the layout, and in Testing, `tests/observability_test.rs` and `common::logs`
  - Commit `feat(NA): log each request in the caller's trace`.

## 4. Integration checks

- [x] 4.1 Run `cargo fmt --all -- --check`, `cargo lint` and `cargo test` with `event-db` and `kafka` running and both test variables set. Then:
  - Run `openspec validate na-json-trace-logs --strict`.
  - Check that `openapi.yml` is unchanged, since there is no endpoint or DTO change, and that only the files in proposal.md (Impact) changed.
  - Run `cargo run` with `LOG_FORMAT=text` and with the default, send `curl -H 'traceparent: 00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01' localhost:3000/api/v1/events`, and confirm that the JSON lines carry that `trace_id`.
