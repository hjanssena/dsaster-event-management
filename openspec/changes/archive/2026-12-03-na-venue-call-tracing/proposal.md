# NA: Trace and log calls to Venue Service (observability 3/6)

GitHub issue #52, the third slice of epic #56. It builds on #50 (#60) and #51 (#62).

## Why

Saving an event's venue calls Venue Service twice (the venue, then its seat map), each through retries. Today none of that is visible in a trace:

- The calls run inside the request's server span, but have no span of their own.
- They send no `traceparent`, so Venue Service cannot continue our trace.
- Only failures are logged, and in different shapes (`Venue Service request failed: …`, `Venue Service answered 500 …`). A retry that later succeeded leaves no trace, and a slow venue save cannot be split into its attempts.

## What Changes

- **A client span per attempt, retries included.**
  - Each is a child of the request's span, named `GET /venues/{id}` or `GET /venues/{id}/map`.
  - It has `otel.kind=client`, `http.request.method`, `url.template`, `server.address`, `server.port`, `peer.service=venue-service`, `http.request.resend_count` on retries, and `http.response.status_code` when Venue Service answered.
  - When the attempt gets no answer it has `error.type`.
  - The span is marked as an error when the attempt is retried or fails.
  - `peer.service` lets Tempo draw the event-management → venue-service edge even before Venue Service exports spans.
- **Trace headers.** Each attempt sends `traceparent`, and `tracestate` when the trace has one, built from its own client span. So Venue Service can continue our trace, and two attempts have the same trace id and different span ids. The sampling flag is the request's.
- **Logs per attempt, inside the attempt's span:**
  - **`venue call started`** at `INFO`, with the attempt number, URL template and `venue_id`.
  - **`venue call finished`** with the attempt number, URL template and `venue_id`, the `status` or the `error` kind, the `outcome` (`success`, `rejected`, `transient` or `failure`) and `duration_ms`. It is at `INFO` for `success` and `rejected`, and at `WARN` for `transient` and `failure`.
  - Neither line ever has the token, the full URL, headers or bodies.
- **Duplicate lines go.** The `WARN` lines `Venue Service request failed: …` and `Venue Service answered <5xx>` are replaced by `venue call finished`.
  - The `ERROR` lines for a rejected token (`401`/`403`), an unexpected `4xx` and an unreadable body stay. They point at a configuration or contract problem.
  - So do the circuit breaker's lines and `venue-service did not answer after retries`.
- **No change to what the client returns, to retries or to the breaker.** `outgoing-call-resilience` and `venue-client` behave exactly as today.
- **Test helper.** `VenueStub::received()` also records each request's `traceparent` and `tracestate`.

No new variables and no new crates: the client spans reuse the subscriber, propagator and exporter from #50 and #51, and `opentelemetry-http`'s `HeaderInjector` writes the headers.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `observability-traces`: adds a client span per Venue Service attempt, and the trace headers each attempt sends.
- `observability-logs`: adds the `venue call started` and `venue call finished` lines and their levels.

## Impact

- **Code:**
  - `src/service/venue_client.rs`:
    - the attempt span, its headers and its two log lines in `HttpVenueClient::get`
    - an attempt counter
    - the URL template per call
    - the server address and port read once from `VENUE_SERVICE_URL`
  - `src/service/resilience.rs` is unchanged: the client counts its own attempts.
- **Tests:**
  - New tests in `tests/observability_test.rs` (headers, ids and log lines) and `tests/trace_export_test.rs` (the exported client spans).
  - The two tests in `tests/observability_test.rs` that read `Venue Service answered 500 Internal Server Error` read `venue-service did not answer after retries` instead, a line written in the request's span.
  - `tests/common/venue_stub.rs`: `Received` gets `traceparent` and `tracestate`.
- **API:** no change. `openapi.yml` stays as it is.
- **Docs:** ADR-012 amendment, and the testing section of AGENTS.md.
- **Deployment:** nothing to configure. With #51's export on, the client spans appear in Tempo under the request's span.
