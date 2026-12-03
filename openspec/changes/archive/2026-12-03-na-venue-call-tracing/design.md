# Design

## Context

- **`HttpVenueClient`** (`src/service/venue_client.rs`):
  - `latest_map` makes two `get` calls: `/venues/{id}`, then `/venues/{id}/map?version=N`.
  - Each `get` runs `Resilience::call`, whose closure gets only the attempt's timeout and returns an `Outcome`: `Success`, `Rejected`, `Failure` or `Transient`.
  - The request is built with `reqwest` 0.12 and the organizer's bearer token.
  - Today, failures write ad hoc lines:
    - `WARN Venue Service request failed: {err}`
    - `WARN Venue Service answered {5xx}`
    - `ERROR` for a rejected token, an unexpected `4xx` and an unreadable body
- **`Resilience::call`** decides retries, backoff and the breaker. It writes `WARN` lines for exhausted retries, a deadline with no time left, and the breaker opening. It is also the place other dependencies (Kafka, #53) will use.
- **The calls already run inside the request's server span.** Their log lines carry the request's ids, but there is no span per call.
- **From #50 and #51:**
  - `tracing-opentelemetry` turns `INFO` spans into OpenTelemetry spans, honouring `otel.name`, `otel.kind` and `otel.status_code`.
  - `telemetry::propagator()` reads and writes W3C headers.
  - Spans are exported when an endpoint is set.
  - An integer field recorded after the span starts must be an `i64`, or it is exported as a string.
- **`VenueStub`** records each request's path and `Authorization`, and runs on the test's runtime.
- **Two tests in `tests/observability_test.rs`** look for the line `Venue Service answered 500 Internal Server Error` as an example of a line written inside a request.

## Goals / Non-Goals

**Goals:**

- One span and one pair of log lines per attempt, so a venue save can be read attempt by attempt in Tempo and Loki.
- Venue Service can continue our trace.
- The event-management → venue-service edge appears in Tempo's service graph.
- The client's results, retries and breaker stay exactly as they are.

**Non-Goals:**

- **Kafka spans and logs.** They come in #53.
- **A generic instrumentation layer in `Resilience`.** Kafka's attempts are not HTTP requests. Once #53 shows what the two have in common, it can be extracted.
- **A span or line when the breaker refuses a call.** No attempt is made, and `Resilience` already logs the breaker.
- **Metrics.** They come in #54.

## Decisions

### 1. The client owns the attempt span; `Resilience` is unchanged

The closure passed to `Resilience::call` already runs once per attempt, so it creates the span there and returns `attempt_future.instrument(span)`.

- The attempt number comes from a counter local to `get`, incremented at the start of each closure call. Changing the closure's signature would change `Resilience`'s API and its unit tests for one caller.
- The span is created at `INFO`, so the span layer traces it, as `info_span!("venue call", ...)`, with:
  - `otel.name = "GET <template>"`, `otel.kind = "client"`
  - `http.request.method = "GET"`, `url.template`, `server.address`, `server.port`, `peer.service = "venue-service"`
  - recorded later: `http.request.resend_count` (only when `attempt > 1`), `http.response.status_code`, `error.type`, `otel.status_code`
- Every integer is recorded as an `i64` (#51).
- **Error status** (`otel.status_code = "error"`) is set when the outcome is `transient` or `failure`. A `rejected` answer (`404`, and the `401`/`403` misconfiguration) is Venue Service's final answer, not a failed call. OpenTelemetry's HTTP conventions mark every client `4xx` as an error, but here a `404` is the expected "unknown venue" answer. Its `ERROR` line already reports the `401`/`403` case.

### 2. URL template and server address

- `get` takes the template (`"/venues/{id}"` or `"/venues/{id}/map"`) and the `venue_id` along with the URL it already takes. The template is the span name and `url.template`, so neither the venue id nor the `version` query reaches them.
- `server.address` and `server.port` are read once in `HttpVenueClient::new` from `VENUE_SERVICE_URL`, with `reqwest::Url` and its scheme's default port. In Shrine that is `platform.traefik`, port 80.
- `peer.service = "venue-service"` is the name Tempo's metrics generator uses for a virtual node when the server side has no spans. That's what draws the edge before Venue Service exports spans. Once it does, Tempo pairs the client and server spans directly.

### 3. Headers from the attempt span

- Inside the closure, after creating the span: `telemetry::propagator().inject_context(&span.context(), &mut HeaderInjector(&mut headers))`. Then `self.client.get(url).headers(headers).bearer_auth(token).timeout(timeout)`.
- `span.context()` (`OpenTelemetrySpanExt`) holds the attempt span's ids. The trace id and flags come from the request's span, which took them from `traceparent`, and the SDK copies the parent's `tracestate` to the child.
- So the header carries the attempt's span id, and Venue Service's server span becomes a child of our client span.
- Without the OpenTelemetry layer (a bare subscriber), the context is empty and no header is sent. That's the same as today.

### 4. The two log lines

Both lines are written inside the attempt span, so they carry the attempt's `span_id` and the request's `trace_id`.

- **`started`:** `info!(attempt, url_template, venue_id, "venue call started")`.
- **`finished`:** `attempt`, `url_template`, `venue_id`, `duration_ms`, `outcome`, `status` when Venue Service answered, and `error` when there is no usable answer. It is at `INFO` for `success` and `rejected`, `WARN` for `transient` and `failure`.
- **`error` kinds**, the same as `error.type`:
  - `timeout`: `reqwest::Error::is_timeout`, on the request or the body
  - `connection`: `is_connect`
  - `request`: any other send error
  - `invalid_body`: a `200` whose body is not the expected JSON
- **One function computes the result.** `attempt()` maps the response to an `AttemptResult { outcome: Outcome<T>, status: Option<u16>, error: Option<&'static str> }`. A wrapper writes the line and the span fields from it and returns the `Outcome`. So the mapping in `get` keeps its current shape, and the line and span always agree with the outcome.
- **Lines removed:** `WARN Venue Service request failed: {err}` and `WARN Venue Service answered {status}`, which `finished` replaces.
  - The `reqwest` error text is dropped with them. Its kind is in `error`, and the text would bring the full URL.
  - The `ERROR` lines for `401`/`403`, an unexpected `4xx` and an unreadable body stay. They name a contract or configuration problem an operator must fix.

### 5. Tests

- **`VenueStub`:** `Received` gets `traceparent: Option<String>` and `tracestate: Option<String>`. A helper parses `traceparent` into trace id, span id and flags.
- **`tests/observability_test.rs`** (lines and headers, with `capture_json`) drives a venue save through `common::app_with_venue`. One test per scenario:
  - Headers: "Venue save with traceparent" (both requests carry the trace id, and each span id equals the `span_id` of that attempt's lines), "Retry", "Caller did not sample" and "Trace state".
  - Lines: "Successful venue save", "Retry after 503", "No answer" (`NO_VENUE_SERVICE`), "Final answer", "Server error" and "Token never logged" (at `trace`).
  - The two tests that read `Venue Service answered 500 Internal Server Error` read `venue-service did not answer after retries` instead, with three scripted `503`s. A Venue line now runs in the attempt span and carries its span id, while `Resilience` writes that line in the request's span, which is what "Line written by a handler" checks.
- **`tests/trace_export_test.rs`** (exported spans, with `OtlpStub`): "Venue save", "Retried attempt", "No answer" and "Final answer", checking:
  - the kind, name and parent (the server span)
  - the attributes
  - the error status
  - that no attribute holds the token or the `version` query

## Risks / Trade-offs

- **More log volume:** two lines per attempt, so four for a normal venue save. → Venue saves are rare (an organizer action), and the lines replace the old failure lines.
- **`peer.service` may not draw the edge** if Tempo's metrics generator has virtual nodes off. → It is still the conventional attribute. The migration plan checks the service graph, and once Venue Service exports spans the edge comes from span pairing.
- **The error status deviates from the HTTP conventions for `4xx`** (decision 1). → It's documented in ADR-012. The status code is on the span, so a query can still pick out `4xx`.
- **Retries of a call are siblings, not children of a call span.** → It keeps one level, as the issue asks. The attempt number and `http.request.resend_count` order them.

## Migration Plan

1. Merge and release. Nothing to configure.
2. In Grafana, save a venue through `/aura`. In Tempo the trace should show the request span with `GET /venues/{id}` and `GET /venues/{id}/map` children, and Loki should show the four lines with that `trace_id`.
3. Check the service graph for the event-management → venue-service edge.
4. Rollback: the previous image.
