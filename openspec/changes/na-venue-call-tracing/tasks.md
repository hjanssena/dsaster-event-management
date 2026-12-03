# Tasks

Each task is one commit, with the message given. Each task's tests must pass before its commit. The change folder is committed with task 1.1. Database tests need `event-db` running and `TEST_DATABASE_URL` set; Kafka tests need `kafka` and `TEST_KAFKA_BROKERS` (ADR-011).

## 1. Trace headers and client spans

- [x] 1.1 Give each Venue Service attempt its client span and trace headers (design §1–§3).
  - **`src/service/venue_client.rs`:**
    - `HttpVenueClient::new` reads `server.address`/`server.port` from the base URL.
    - `get` takes the URL template and the `venue_id` and counts its attempts.
    - Each attempt runs in `info_span!("venue call", ...)` with the attributes of design §1, all integers as `i64`.
    - Each attempt sends `traceparent`/`tracestate` from its span through `telemetry::propagator()` and `HeaderInjector`.
    - It records `http.response.status_code`, `error.type`, `http.request.resend_count` and the error status on `transient`/`failure`.
  - **`tests/common/venue_stub.rs`:** `Received` records `traceparent` and `tracestate`, with a helper that parses `traceparent`.
  - **Verify in `tests/observability_test.rs`**, one test per scenario of "Venue Service requests carry the attempt's trace context": "Venue save with traceparent" (trace id, and two different span ids), "Retry", "Caller did not sample" and "Trace state".
  - **Verify in `tests/trace_export_test.rs`**, one test per scenario of "Each Venue Service attempt runs in a client span": "Venue save", "Retried attempt", "No answer" and "Final answer". Each checks the name, kind, parent, attributes and error status, and that no attribute holds the token or the `version` query.
  - The two tests in `tests/observability_test.rs` that read `Venue Service answered 500 Internal Server Error` read `venue-service did not answer after retries` instead (three scripted `503`s). The old line now runs in the attempt span, while that one is written by `Resilience` in the request's span, which is what "Line written by a handler" checks.
  - **ADR-012 amendment:** the client span per attempt, its attributes, `peer.service`, the error status rule and its deviation for `4xx`, and the headers.
  - Commit `feat(NA): trace each Venue Service attempt and send its trace context`.

## 2. Attempt logs

- [ ] 2.1 Log each attempt (design §4).
  - Write `venue call started` and `venue call finished` inside the attempt span, from one attempt result that also sets the span fields.
  - Remove the `WARN` lines `Venue Service request failed: …` and `Venue Service answered <status>`. Keep the `ERROR` lines.
  - **Verify in `tests/observability_test.rs`**, one test per scenario of "Every Venue Service attempt is logged when started and when finished": "Successful venue save", "Retry after 503", "No answer", "Final answer", "Server error" and "Token never logged".
  - Extend "Venue save with traceparent" so each request's span id equals the `span_id` of its attempt's `started` and `finished` lines.
  - **Docs:** ADR-012 gets the two lines, their fields and levels, and the removed lines. AGENTS.md Testing gets `VenueStub` recording `traceparent`, and venue call tests going in `tests/observability_test.rs` and `tests/trace_export_test.rs`.
  - Commit `feat(NA): log each Venue Service attempt when started and finished`.

## 3. Integration checks

- [ ] 3.1 Run `cargo fmt --all -- --check`, `cargo lint` and `cargo test` with `event-db` and `kafka` running and both test variables set. Then:
  - Run `openspec validate na-venue-call-tracing --strict`.
  - Check that `openapi.yml` is unchanged.
  - Run the binary against a stub Venue Service and a local OTLP listener. Save a venue with a `traceparent`, and confirm the four log lines with its trace id, the client spans in the export, and no token in the output.
