# Design: T-198 publish job, outbox relay and Kafka

## Context

See proposal.md (Why). The code that shapes the approach:

- **Outbox writes.** `EventRepository::update_event` (#196, #197) already writes `EventPublished`/`EventUpdated` rows with the full envelope (`EventMessage`) in the edit's transaction. The write is inline in step 6 and builds the event object from `active_zones`.
- **Outbox table.** `id BIGSERIAL`, `event_id`, `type`, `version`, `payload JSONB`, `created_at`, `sent_at`. Partial index `idx_outbox_unsent`.
- **Configuration.** `AppConfig` already reads `PublishJobConfig` (`visibility_lead_days`, `interval`, `batch_size`), `OutboxConfig` (`relay_interval`, `batch_size`, `max_backoff`), `KafkaConfig` (`brokers`, `events_topic`, `message_timeout`) and `IdempotencyConfig.key_ttl`.
- **Startup.** `main.rs` runs migrations and serves the router; nothing runs in the background. Database connections set `TimeZone = UTC` and `statement_timeout` (TMP01).
- **Test environment.** Tests run on `TestDb` (one database each). There is no Kafka in compose or CI.

## Goals / Non-Goals

**Goals**
- The job and the relay follow ADR-003, ADR-004 and ADR-009 exactly: one transaction per published event, one advisory-locked transaction per relay run.
- Every `EventPublished` comes from one shared outbox-write function, whether a request or the job published the event.
- Tests use a real broker, with a topic per test (ADR-011).

**Non-Goals**
- Graceful shutdown that drains the relay. A crash between Kafka's acknowledgement and the commit resends rows, which consumers drop by version (ADR-009).
- Kafka TLS or SASL: the shared broker on Shrine is reached in plaintext inside the cluster. A later ticket can add it if `infra` requires it.
- Consumers (Booking, Search).

## Decisions

### 1. `EventPublisher` and `KafkaPublisher` (`src/service/event_publisher.rs`)

```rust
#[async_trait] pub trait EventPublisher: Send + Sync {
    async fn publish(&self, key: &str, payload: &[u8]) -> Result<(), String>;
}
pub struct KafkaPublisher { producer: FutureProducer, topic: String }
impl KafkaPublisher {
    pub fn client_config(kafka: &KafkaConfig) -> ClientConfig; // bootstrap.servers, enable.idempotence=true, acks=all, message.timeout.ms
    pub fn new(kafka: &KafkaConfig) -> Result<Self, String>;
}
```

- **Sending.** `publish` sends a `FutureRecord` with the key and payload and awaits the delivery report. librdkafka retries within `message.timeout.ms` (`KAFKA_MESSAGE_TIMEOUT_MS`) and reports failure after it, which bounds each send (ADR-008).
- **Startup.** Creating the producer does not contact the broker, so the service starts while Kafka is down.
- **Crate.** `rdkafka` 0.40 with the features `cmake-build` (vendored librdkafka, statically linked) and `tokio`. Default features are disabled except `libz`, so no system librdkafka or OpenSSL is needed.

### 2. `PropagationRepository` (`src/repository/propagation_repo.rs`)

It's a concrete struct over `DatabaseConnection`: its only callers are the two background loops, which tests run against the real database, so no trait object is needed.

- **`publish_next_due(lead_days) -> Result<Option<Uuid>, AppError>`.** One transaction:
  1. Run ADR-003's `UPDATE events SET published_at = now(), version = version + 1, updated_at = now() WHERE id = (SELECT id ... FOR UPDATE SKIP LOCKED LIMIT 1) RETURNING *`.
  2. Read the event's active zones.
  3. Call `write_outbox(EventPublished, occurred_at = published_at)`.
  4. Commit.
- **`purge_expired_keys(ttl_hours) -> Result<u64, AppError>`.** Runs `DELETE FROM idempotency_keys WHERE created_at < now() - make_interval(hours => $1)`.
- **`relay_batch(batch_size, &dyn EventPublisher) -> Result<RelayRun, AppError>`.** One transaction:
  1. `SELECT pg_try_advisory_xact_lock(RELAY_LOCK_ID)`. If it returns false: roll back and return `RelayRun { locked_out: true, .. }`.
  2. `SELECT id, event_id, payload FROM outbox WHERE sent_at IS NULL ORDER BY id LIMIT $1`.
  3. For each row in order: `publish(event_id, payload bytes)`. On `Err`, log it, set `failed`, and stop.
  4. `UPDATE outbox SET sent_at = now() WHERE id = ANY($acknowledged)`, then commit.
- **`RELAY_LOCK_ID`** is `0x4f5554424f58` ("OUTBOX"), a fixed `i64` (ADR-009).
- **`RelayRun { locked_out, read, sent, failed }`** tells the loop how to wait.

`write_outbox(conn, event, zones, kind, occurred_at)` and `active_zones` become `pub(crate)` functions in `event_repo.rs`. Step 6 of `update_event` calls `write_outbox`, so request-published and job-published messages are built the same way.

### 3. Loops (`src/service/publish_job.rs`, `src/service/outbox_relay.rs`)

- **`publish_job::drain(repo, lead_days, batch_size) -> Result<u32, AppError>`.** Calls `publish_next_due` up to `batch_size` times, stopping early at `None`, and returns the count.
- **`publish_job::spawn(repo, config)`.** Each round:
  1. Purge expired keys.
  2. Run `drain`.
  3. If it published `batch_size` events, loop again immediately. Otherwise sleep `EVENT_PUBLISH_JOB_INTERVAL_SECONDS`.
  Errors are logged, and the loop waits for the interval.
- **`outbox_relay::Backoff { interval, max, current }`.**
  - `failure()` doubles `current` (starting from `interval`), capped at `max`, and returns the wait.
  - `success()` resets it to `interval`.
  - Pure, unit-tested.
- **`outbox_relay::spawn(repo, publisher, config)`.** Each round runs `relay_batch`:
  - `failed`, or a database error: wait `backoff.failure()`.
  - Otherwise call `success()`. If `read == batch_size` and nothing failed, run again at once; else wait `interval`.
  - A locked-out run waits `interval`.
- **Startup.** `main.rs` builds `KafkaPublisher` and spawns both loops with `tokio::spawn` before serving. A Kafka config error, such as an empty broker list, is logged, and the relay is not started. The rest of the service still runs, and messages wait in the outbox.

### 4. Kafka for development and CI

- **`docker-compose.yml`** gets a `kafka` service: the `apache/kafka:3.9.0` image (single-node KRaft, image defaults, `localhost:9092`). `event-api` gets `KAFKA_BROKERS=kafka:9092`.
  - For the compose network, `event-api` needs `kafka:9092` advertised. The image's default listener advertises `localhost:9092`.
  - So the service sets `KAFKA_LISTENERS`/`KAFKA_ADVERTISED_LISTENERS` with two listeners: `PLAINTEXT://localhost:9092` for the host and tests, `DOCKER://kafka:29092` for containers. It also sets the KRaft controller settings that the image requires once any `KAFKA_*` variable is given, plus `KAFKA_NUM_PARTITIONS=3`, so local topics match the shared broker's defaults.
- **CI's `test` job** gets an `apache/kafka:3.9.0` service with its defaults (port 9092, health check with `kafka-broker-api-versions.sh`) and `TEST_KAFKA_BROKERS: localhost:9092`. The ticket authorizes this workflow edit.
- **The Dockerfile builder stage** installs `cmake g++ make` for the vendored librdkafka.

### 5. Tests

- **`tests/common/kafka.rs`:**
  - `test_brokers()` reads `TEST_KAFKA_BROKERS`, or panics naming it and `docker compose up -d kafka`.
  - `topic()` returns `events.lifecycle.test-<uuid>`, which the broker auto-creates on first use.
  - `publisher(topic, brokers)` builds a `KafkaPublisher` with a 5-second message timeout.
  - `read(topic, n)` reads `n` messages from the start of the topic with a fresh consumer group and returns `(key, JSON value)` pairs. It fails after 15 seconds.
- **`tests/publish_job_test.rs`** (database only): due, not yet visible, draft and already-published events; the late event; the batch of 2 out of 5 drained at once; two concurrent `drain` calls over 10 events; the purge.
- **`tests/outbox_relay_test.rs`** (database and Kafka):
  - **Single event:** a published event reaches the topic with key, envelope and `sent_at`.
  - **Order:** publish then two edits arrive in version order.
  - **Batch size:** 5 rows with batch size 2 take 3 runs and arrive in order.
  - **Lock held:** another transaction holding `RELAY_LOCK_ID` means nothing is sent.
  - **Two relays:** `tokio::join!` of two runs; every version arrives once, in order.
  - **Third row fails:** a test-only `FailOn` wrapper around the real publisher fails its third call. Rows 1–2 are sent, rows 3–5 unsent, and the topic holds only 2 messages.
  - **Outage:** a publisher to a closed port with a 1-second timeout fails. Edits through the router still answer `200`. Then the real publisher delivers both versions in order.
- **Unit tests:** `Backoff` in `outbox_relay.rs`, and `client_config` in `event_publisher.rs`.

## Risks / Trade-offs

- [The vendored librdkafka build adds minutes to cold builds] → It's cached by `rust-cache` in CI and by Docker layers. It's the cost of the idempotent producer.
- [A relay run holds a transaction and a connection while Kafka confirms the batch] → It's bounded by `KAFKA_MESSAGE_TIMEOUT_MS`, as ADR-009 accepts. The pool has room, because only one instance relays.
- [Rows committed with a lower `id` after a higher one was sent] → They're always different events (ADR-009), and per-event order holds.
- [The local broker uses 3 partitions, CI's 1] → Ordering is per key in both. Tests don't depend on the partition count.

## Migration Plan

No schema change: the `outbox` and `idempotency_keys` tables exist since #195. Set `KAFKA_BROKERS` in each environment; on Shrine that's `resource.kafka.bootstrapServers` once `infra` grants `aura` access (#199). Until then the relay backs off and rows wait. Rolling back stops publishing, and unsent rows are kept for the next release.
