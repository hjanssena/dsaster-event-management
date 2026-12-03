# Design

## Context

- **Writing rows.** `write_outbox` (`src/repository/event_repo.rs`) writes the outbox row in the transaction that changed the event. It is called from two places:
  - the request path (`event_repo.rs`), inside the request's server span from #50
  - the publish job (`PropagationRepository::publish_next_due`), which today runs in no span
- **Sending rows.** `PropagationRepository::relay_batch` sends rows in one transaction:
  - It takes `pg_try_advisory_xact_lock` and reads up to `OUTBOX_RELAY_BATCH_SIZE` unsent rows in `id` order.
  - It calls `EventPublisher::publish(key, payload)` per row and stops at the first failure.
  - It marks the acknowledged rows sent.
  - `outbox_relay::spawn` runs it every `OUTBOX_RELAY_INTERVAL_MS`, with backoff.
- **`EventPublisher`** has one real implementation, `KafkaPublisher` (rdkafka `FutureProducer`, idempotent, `acks=all`). Tests wrap it in `FailOn` to make one chosen send fail. `publish` returns `Result<(), String>`, so the partition, the offset and the error code are lost.
- **From #50–#52:**
  - `telemetry::propagator()` reads and writes W3C headers.
  - `Span::set_parent` works on a span not yet entered, as `request_trace` uses it.
  - Log lines take `trace_id`/`span_id` from the entered span's OpenTelemetry context.
  - Integers recorded later must be `i64`.
  - The sampler is `ParentBased(AlwaysOn)`.
- **Tests:**
  - `tests/common/kafka.rs` reads messages back as (key, value) and ignores headers.
  - `tests/storage_test.rs` rolls back the last migration and expects the initial tables. That only holds while the target schema migration is the last one.

## Goals / Non-Goals

**Goals:**

- A consumer can continue the trace of the request, or job run, that produced a message, however late the message is sent.
- The relay's work appears in Tempo and Loki row by row, without a span every `OUTBOX_RELAY_INTERVAL_MS` while idle.
- The message key and value, and the relay's order, batching, lock and backoff, stay unchanged.

**Non-Goals:**

- **Instrumenting Booking or Search.** The contract states the rule; each team applies it.
- **Metrics.** They come in #54.
- **Moving the relay or the publisher onto `Resilience`.** The relay has its own backoff (ADR-008), and librdkafka retries within `KAFKA_MESSAGE_TIMEOUT_MS`.
- **`peer.service` on the producer span.** Tempo pairs producer and consumer spans for the service graph once a consumer continues the trace.

## Decisions

### 1. The stored context is the propagator's carrier, as JSON text

`write_outbox` injects `Span::current().context()` with `telemetry::propagator()` into a map. It stores that map as a JSON object, for example `{"traceparent":"00-…-01","tracestate":"vendor=value"}`, in `trace_context text`.

- **An empty map is stored as `NULL`.** That happens when the span is not traced or there is no OpenTelemetry layer.
- **Why the carrier:** it is exactly what goes into the Kafka headers, and the same propagator extracts it, so tracestate and future fields need no new columns.
- **Why `text`, as the issue asks:** the column is only ever read back whole, never queried.
- **Alternatives rejected:**
  - Two columns (`traceparent`, `tracestate`): more schema for no query need.
  - Only `traceparent`: it drops `tracestate`.

For an edit, the current span is the request's server span, so the stored parent is that span. For the job, it is the job run's span (decision 2).

### 2. The publish job run is a root span

`run_once` runs inside `info_span!(parent: None, "publish job", otel.name = "publish job", published = Empty, purged = Empty)`, recording both counts as `i64` at the end.

- `parent: None` makes it a new trace even if a caller has a span.
- `drain`'s `Published event … at its visibility moment` line, and the rows it writes, then carry the run's trace id.
- **Every run exports a span, idle or not:** one per `EVENT_PUBLISH_JOB_INTERVAL_SECONDS`, 1440 a day by default. The context has to exist before the run knows whether it will publish anything, because the row is written inside it. The relay, which runs every second, avoids idle spans (decision 3).

### 3. The relay run span exists only when rows were read

`relay_batch` keeps the transaction, the lock, the read and the marking. Once it has read at least one row, it calls a new `outbox_relay::send_rows(publisher, &rows) -> Sent { acknowledged, failed }` in the service layer.

- `send_rows` creates `info_span!(parent: None, "outbox relay", otel.name = "outbox relay", read, sent = Empty, otel.status_code = Empty)`, sends the rows inside it, and sets the error status when the batch stopped at a failure.
- A locked-out or empty run never calls it, so it creates no span.
- **Why split it:** `relay_batch` already calls `EventPublisher`, but the spans, headers and log lines are behavior, not data access. `send_rows` keeps them out of the repository and gives tests one function to drive.

### 4. The producer span takes the stored parent and links the run

For each row, inside the run span:

- **The span:** `info_span!("kafka send", otel.name = "send <topic>", otel.kind = "producer", messaging.system = "kafka", messaging.operation.type = "send", messaging.destination.name, messaging.kafka.message.key, outbox.id, messaging.destination.partition.id = Empty, messaging.kafka.offset = Empty, error.type = Empty, otel.status_code = Empty)`.
- **Its parent, when the row has a context:** `set_parent(propagator.extract(&stored_map))` before the span is entered, then `add_link(run span's SpanContext)`. Its trace is then the request's, and Tempo can jump from it to the relay run.
- **Its parent, without a context:** it stays the run span, its tracing parent.
- **Sampling follows the parent** (`ParentBased`). An unsampled request's producer span is not exported, but its trace id and flag still reach the headers and log lines, as for Venue Service in #52.
- **After the send:**
  - If acknowledged: `messaging.destination.partition.id` (a string, per the conventions) and `messaging.kafka.offset` (`i64`).
  - If not: `error.type` set to the Kafka error code, and `otel.status_code = "error"`.

### 5. Headers come from the producer span, and only for rows with a context

When the row has a stored context, the producer span's context is injected into a map. Its `traceparent` and `tracestate` become Kafka headers (`rdkafka::message::OwnedHeaders`).

- **The span id in `traceparent` is the producer span's**, so a consumer span becomes its child.
- **A row without context gets no headers.** Otherwise every such row in a batch would share the relay run's trace, and unrelated consumers would join one trace. This also covers rows written before the migration.

### 6. `EventPublisher` carries headers and returns the delivery

```rust
pub struct OutgoingMessage<'a> { pub key: &'a str, pub payload: &'a [u8], pub headers: Vec<(String, String)> }
pub struct Delivery { pub partition: i32, pub offset: i64 }
pub struct PublishError { pub code: String, pub message: String }

trait EventPublisher {
    fn topic(&self) -> &str;
    async fn publish(&self, message: OutgoingMessage<'_>) -> Result<Delivery, PublishError>;
}
```

- **`KafkaPublisher`:**
  - It maps `send`'s `(partition, offset)` to `Delivery`.
  - For an error, `code` is `rdkafka_error_code()`'s name (`MessageTimedOut` for an unreachable broker within `KAFKA_MESSAGE_TIMEOUT_MS`), or `KafkaError` when there is none.
- **`FailOn`** returns `code: "Injected"`.
- **`topic()`** gives the span name and the log fields without passing the config around.

### 7. Two log lines per row

Inside the producer span:

- **`started`:** `info!(topic, key, outbox_id, type, version, "kafka send started")`.
- **`finished`:**
  - `acked`: `info!` with `partition` and `offset`.
  - `failed`: `warn!` with `error` (the `PublishError` message).
  - Both carry `duration_ms`, measured around `publish`.
- **The payload is never a field.**
- **Lines removed and kept:** the old `warn!("Outbox row {} (event {}) not sent: {err}")` is removed. The run-level `Outbox relay stopped after …` and `Outbox relay run failed: …` lines stay, outside any span, as today.

### 8. Contract and consumer rule

The Kafka section of the contract gets a **Headers** table:

- `traceparent`: optional, W3C, set when the change came from a traced request or job run.
- `tracestate`: optional.

It also gets consumer rule 6: "Extract `traceparent`/`tracestate` from the headers with a W3C propagator. Process the message in a span of kind consumer whose parent is that context, and log `kafka message received` and `kafka message processed` (`outcome`, `duration_ms`) inside it. A message without the headers is processed in a new trace." Rules 1–5 stay as they are, and headers never affect state.

### 9. Tests

- **`tests/storage_test.rs`:**
  - The round trip of the new migration, rolling back one step.
  - The existing rollback test rolls back two steps to reach the initial tables.
- **`tests/publish_job_test.rs`** (with `capture_json`): "Published by the job", reading the row's `trace_context`.
- **`tests/outbox_relay_test.rs`** (real Kafka, `read_messages` returning headers):
  - "Written outside a trace" and "Edit with traceparent" (row and message)
  - "Caller did not sample", "Trace state", "Row without trace context" and "Sent after an outage"
  - the key and value check
- **`tests/trace_export_test.rs`** (`OtlpStub`):
  - "Job run", "Idle relay run" and "Relay run with rows"
  - the three producer span scenarios
- **`tests/observability_test.rs`:** the three log scenarios.
- **Request scenarios** go through `common::app` with a `traceparent`, then `relay_batch` with a real publisher.

## Risks / Trade-offs

- **A message sent long after its request lands in an old trace.**
  - The producer span may arrive minutes or hours after the rest of its trace. Tempo still assembles it by trace id within retention.
  - Beyond retention, the producer span has a missing parent, and its link to the relay run keeps it findable.
  - → This is accepted: continuing the organizer's trace is the goal of the issue.
- **One span per publish job run, idle or not** (decision 2). → 1440 small spans a day by default. If that proves noisy, the run span can later be created only once a due event is found, at the cost of the "one span per run" rule.
- **`tracestate` comes from the caller** and is stored as given. → The propagator validates it, and W3C limits it to 32 entries, so the column stays small.
- **The `EventPublisher` signature changes.** → It has one real implementation and one test wrapper, both updated in the same task.
- **The rollback test now depends on the migration count.** → It rolls back to the initial tables explicitly by count, and the new round-trip test covers the new migration alone.
