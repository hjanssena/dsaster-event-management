# Tasks

Each task is one commit, with the message given, and its tests must pass before that commit. The change folder is committed with task 1.1. Database tests need `event-db` running and `TEST_DATABASE_URL` set. Kafka tests need `kafka` running and `TEST_KAFKA_BROKERS` set (ADR-011).

## 1. Stored trace context

- [x] 1.1 Store the writer's trace context with each outbox row (design §1–§2).
  - **Migration:** `src/migration/m20261202_000001_outbox_trace_context.rs` adds a nullable `outbox.trace_context text` column, and its `down` drops the column. Register it in `src/migration/mod.rs`, and add `trace_context: Option<String>` to `src/model/outbox.rs`.
  - **`write_outbox`** stores the propagator's carrier of `Span::current()` as a JSON object, or `NULL` when it is empty.
  - **`publish_job::run_once`** runs in a root span `publish job`, recording `published` and `purged` as `i64`.
  - **Verify in `tests/storage_test.rs`:**
    - "Trace context round trip"
    - The existing rollback test rolls back two migrations to reach the initial tables.
  - **Verify in `tests/publish_job_test.rs`:** "Published by the job".
  - **Verify in `tests/outbox_relay_test.rs`:** "Edit with traceparent" for the row (the trace id, and the span id of the `request completed` line), and "Written outside a trace".
  - **Test harness:** `common::logs::capture` keeps a second, no-op dispatcher registered for the process. With only one dispatcher, tracing-core caches a callsite's interest from whichever thread reaches it first, so a parallel test without a capture disabled the request's callsites for the one test that captured. This was found while writing "Edit with traceparent", which failed about half the time in `tests/outbox_relay_test.rs`.
  - **Docs:** `docs/architecture/data-model.md` (the `outbox` column), and an ADR-012 amendment on the stored context and the publish job run span.
  - Commit `feat(NA): store the writer's trace context with each outbox row`.

## 2. Producer spans and headers

- [ ] 2.1 Send each row in a producer span with its trace headers (design §3–§6).
  - **`src/service/event_publisher.rs`:** `OutgoingMessage`, `Delivery`, `PublishError` and `topic()`. `KafkaPublisher` sends `OwnedHeaders` and maps the partition, offset and error code.
  - **`src/service/outbox_relay.rs`:** `send_rows` creates the `outbox relay` run span, a producer span per row with the stored parent and a link to the run, and the headers from the producer span (none for a `NULL` context). It records the delivery or the error.
  - **`src/repository/propagation_repo.rs`:** `relay_batch` calls `send_rows` only when it read rows, and marks the acknowledged ids.
  - **`tests/common/kafka.rs`:** `read_messages` returns the key, value and headers of each message, and `read` keeps its current shape on top of it. `FailOn` follows the new signature.
  - **Verify in `tests/outbox_relay_test.rs`**, the scenarios of "Kafka messages carry the row's trace context": "Edit with traceparent" (the header, and the key and value equal to the event id and the row's payload), "Caller did not sample", "Trace state", "Row without trace context" and "Sent after an outage".
  - **Verify in `tests/trace_export_test.rs`:**
    - "Job run", "Idle relay run" and "Relay run with rows"
    - "Edit then relay", "Unreachable broker" and "Row without trace context" of the producer span requirement
  - **Docs:**
    - The ADR-012 amendment gets the run spans, the producer span, its link and the headers.
    - The contract's Kafka section gets the **Headers** table and consumer rule 6 (design §8).
  - Commit `feat(NA): send each outbox row in a producer span with its trace context`.

## 3. Send logs

- [ ] 3.1 Log each Kafka send (design §7).
  - Write `kafka send started` and `kafka send finished` inside the producer span. Remove the `WARN` line `Outbox row … not sent: …`.
  - **Verify in `tests/observability_test.rs`:** "Edit then relay", "Unreachable broker" and "Payload never logged".
  - **Docs:**
    - ADR-012 gets the two lines, their fields and levels, and the removed line.
    - AGENTS.md Testing gets `read_messages` with headers, and where the Kafka trace and send log tests go.
  - Commit `feat(NA): log each Kafka send when started and finished`.

## 4. Integration checks

- [ ] 4.1 Run `cargo fmt --all -- --check`, `cargo lint` and `cargo test` with `event-db` and `kafka` running and both test variables set. Then:
  - Run `openspec validate na-kafka-trace-propagation --strict`.
  - Check that `openapi.yml` is unchanged.
  - Run the binary against a local Kafka and OTLP listener. Edit a published event with a `traceparent`, and confirm:
    - the message's `traceparent` header has that trace id
    - the `kafka send` lines have that trace id
    - the export holds `outbox relay` and `send <topic>`
    - an idle minute exports no relay span
