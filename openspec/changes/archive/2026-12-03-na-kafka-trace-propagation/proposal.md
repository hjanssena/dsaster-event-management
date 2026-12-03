# NA: Propagate the trace through Kafka messages (observability 4/6)

GitHub issue #53, the fourth slice of epic #56. It builds on #50 (#60), #51 (#62) and #52 (#64).

## Why

An organizer's edit reaches Booking and Search through the outbox: the request writes an outbox row, and the relay sends it to `events.lifecycle` up to `OUTBOX_RELAY_INTERVAL_MS` later, or much later after a Kafka outage. Today the trace stops at the outbox:

- The row does not record which request wrote it, so when the relay sends it nothing links the message back to that request.
- The message carries no `traceparent`, so a consumer cannot continue the trace.
- The relay and the publish job run in no span, so their log lines have no `trace_id`.
- A send is logged only when it fails (`Outbox row … not sent: …`). A slow or late message cannot be followed from edit to topic.

## What Changes

- **The outbox row keeps its writer's trace context.**
  - A migration, `m20261202_000001_outbox_trace_context`, adds a nullable `outbox.trace_context text` column.
  - `write_outbox` stores the W3C context (`traceparent`, and `tracestate` when there is one) of the span it runs in. That is the request's server span for an edit, and the job run's span for an event the publish job publishes.
  - A row written outside any trace gets `NULL`. So do the rows already in the table.
- **Background runs get root spans.**
  - Each publish job run is a span `publish job`. It is the root of a new trace.
  - Each relay run that reads at least one row is a span `outbox relay`, also a root. A run that reads nothing, or doesn't get the lock, creates no span, so an idle relay exports nothing.
- **A producer span per row.**
  - It is named `send <topic>` with `otel.kind=producer`, and has `messaging.system=kafka`, `messaging.operation.type=send`, `messaging.destination.name`, `messaging.kafka.message.key` and `outbox.id`.
  - When Kafka acknowledges the row, it also has `messaging.destination.partition.id` and `messaging.kafka.offset`. When the send fails, it has `error.type` and an error status.
  - Its parent is the row's stored context, and it links to the relay run's span. A row without context is a child of the relay run's span.
- **Kafka headers.**
  - The message carries `traceparent` from the producer span, so the sampling flag is the writer's. It also carries `tracestate` when the row has one.
  - A row without stored context is sent without either header.
  - The key and value do not change, and the envelope gets no trace field.
- **Logs per row,** inside the producer span, so they carry the row's `trace_id`:
  - `kafka send started` at `INFO`, with `topic`, `key`, `outbox_id`, `type` and `version`.
  - `kafka send finished` with the same fields plus `outcome` (`acked` or `failed`) and `duration_ms`. It also has `partition` and `offset` when acked, and `error` when failed. It is at `INFO` when acked and at `WARN` when failed.
  - Neither line includes the payload.
  - `kafka send finished` replaces the `WARN` line `Outbox row … not sent: …`. The run-level `WARN` `Outbox relay stopped after …` stays.
- **`EventPublisher` sends headers and reports where the message landed.** `publish` takes the key, payload and headers, and returns the partition and offset, or an error with the Kafka error code. The relay's order, batching, advisory lock and backoff stay unchanged.
- **Contract.**
  - The Kafka section of `docs/event-propagation/contract-event-service.md` documents the optional `traceparent` and `tracestate` headers.
  - A new consumer rule asks consumers to extract them and process the message in a consumer span whose parent is the producer span. Consumers log `kafka message received` and `kafka message processed` (with `outcome` and `duration_ms`).
- **ADR-012 amendment:** the stored context, the root spans, the producer span and its link, the headers, and the consumer rule.

No new crates and no new variables. The spans reuse the subscriber, propagator and exporter from #50 and #51, and `rdkafka`'s `OwnedHeaders` carries the headers.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `observability-traces`: the outbox row's stored context, root spans for the publish job and relay runs, a producer span per row, and the Kafka headers.
- `observability-logs`: the `kafka send started` and `kafka send finished` lines.
- `event-storage`: the `trace_context` column and its migration round trip.

## Impact

- **Database:** a new migration adds one nullable column. Existing rows keep `NULL` and are sent without headers. The rollback drops the column and keeps the rows.
- **Code:**
  - `src/migration/` (the new migration) and `src/model/outbox.rs` (`trace_context`).
  - `src/repository/event_repo.rs`: `write_outbox` stores the context.
  - `src/service/publish_job.rs`: the run span.
  - `src/service/event_publisher.rs`: the headers, the delivery, and the error code.
  - `src/service/outbox_relay.rs`: a `send_rows` that owns the run span, the producer spans, the headers and the log lines.
  - `src/repository/propagation_repo.rs`: `relay_batch` keeps the lock, the read and the marking, and calls `send_rows`.
- **Tests:**
  - New tests in `tests/storage_test.rs`, `tests/publish_job_test.rs`, `tests/outbox_relay_test.rs`, `tests/trace_export_test.rs` and `tests/observability_test.rs`.
  - `tests/common/kafka.rs` reads headers back.
  - The `FailOn` publisher in `tests/outbox_relay_test.rs` follows the new `publish` signature.
  - The existing rollback test in `tests/storage_test.rs` rolls back two migrations to reach the initial tables.
- **API:** no change. `openapi.yml` stays as it is.
- **Contract:** Kafka messages may carry two new headers. Consumers that ignore headers are unaffected.
- **Docs:** the contract, ADR-012, `docs/architecture/data-model.md` (the new column) and AGENTS.md (testing).
- **Deployment:** the migration runs at startup. Nothing to configure.
