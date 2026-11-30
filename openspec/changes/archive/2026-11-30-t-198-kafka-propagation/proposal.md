# T-198: Propagate public events to Kafka with the publish job and outbox relay

## Why

Since #196, every public change writes a full-state message to the `outbox` table, but nothing sends it. Events that reach their visibility moment with no request in flight are never published (C6, ADR-003). Booking Service and Search Service learn about events only through `events.lifecycle` ([contract](../../../docs/event-propagation/contract-event-service.md#kafka-topic-eventslifecycle)), so until both pieces exist no event ever reaches them. The `Idempotency-Key` rows of #196 also grow forever, because nothing purges them.

## What Changes

- **Publish job (ADR-003):** runs every `EVENT_PUBLISH_JOB_INTERVAL_SECONDS`.
  - It publishes each `Scheduled` event whose `sale_starts_at - EVENT_VISIBILITY_LEAD_DAYS` (24-hour days) has passed, one event per transaction: `FOR UPDATE SKIP LOCKED`, `published_at = now()`, `version + 1`, and an `EventPublished` outbox row with the full event.
  - A run publishes at most `EVENT_PUBLISH_JOB_BATCH_SIZE` events, and starts the next run at once when it hit that limit.
  - Late events are published after an outage. Jobs on several instances split the work.
  - Each run also purges `idempotency_keys` older than `IDEMPOTENCY_KEY_TTL_HOURS`.
- **Outbox relay (ADR-009):** runs every `OUTBOX_RELAY_INTERVAL_MS`.
  - Each run is one transaction that takes `pg_try_advisory_xact_lock`. Without the lock it reads nothing, so only one instance sends at a time.
  - With the lock, it sends up to `OUTBOX_RELAY_BATCH_SIZE` unsent rows in `id` order to `KAFKA_EVENTS_TOPIC`. The key is `event_id` and the value is the stored message envelope.
  - It sets `sent_at` only on rows Kafka acknowledged, and stops the batch at the first failure.
  - After a failure it waits twice as long each time, up to `OUTBOX_RELAY_MAX_BACKOFF_MS`. It starts the next run at once when a batch was full.
- **Kafka producer (ADR-008):** idempotent (`enable.idempotence=true`, `acks=all`), with each message limited to `KAFKA_MESSAGE_TIMEOUT_MS`. It sits behind an `EventPublisher` trait. The topic is created on first use with the broker's defaults: on the shared platform broker that's 3 partitions, 7-day retention and no compaction.
- **Kafka outages:** organizers keep editing while Kafka is down. Messages wait in the outbox and are delivered in order when Kafka returns.
- **Local and CI Kafka:** `docker-compose.yml` gets a single-node Kafka (KRaft, 3 default partitions). CI's `test` job gets a Kafka service container and `TEST_KAFKA_BROKERS`; the ticket authorizes that workflow edit. Tests that need Kafka read `TEST_KAFKA_BROKERS`, and fail with instructions when it's missing, as the database harness does.
- **Docker image:** the builder stage installs `cmake` and `g++` to build the vendored librdkafka.

## Capabilities

### New Capabilities

- `outbox-relay`: how outbox rows reach Kafka. It covers the single sender, `id` order, the key and value, `sent_at` on acknowledgement, stopping at a failure, backoff, recovery after an outage, and the producer's delivery guarantees.

### Modified Capabilities

- `event-publication`: adds the scheduled publish job: when it publishes, once per event, batches, late publication, and several instances.
- `idempotent-create`: adds purging expired keys.
- `test-infrastructure`: adds running tests against a real Kafka broker.

## Impact

- **Code:**
  - New:
    - `src/service/publish_job.rs` (the job loop)
    - `src/service/outbox_relay.rs` (the relay loop and backoff)
    - `src/service/event_publisher.rs` (`EventPublisher` and `KafkaPublisher`)
    - `src/repository/propagation_repo.rs` (publish one due event, purge keys, relay batch under the advisory lock)
  - Changed:
    - `src/repository/event_repo.rs` (the outbox write is shared)
    - `src/main.rs` (spawns the job and the relay)
    - `Cargo.toml` and `Cargo.lock`, `Dockerfile`, `docker-compose.yml`, `.github/workflows/validation.yml`
- **New crate:** `rdkafka` 0.40, the librdkafka binding, with the `cmake-build` feature (vendored and statically linked) and `tokio`. It's the only maintained Rust Kafka client with an idempotent producer, which ADR-008 requires. Building it needs cmake and a C++ compiler: they're present on `ubuntu-latest` and locally, and the Dockerfile gains them.
- **Tests:**
  - New: `tests/common/kafka.rs` (test broker, a topic per test, a consumer to read what was sent), `tests/publish_job_test.rs`, `tests/outbox_relay_test.rs`.
- **API:** no change. `openapi.yml` stays as it is.
- **Docs:**
  - AGENTS.md: the job, relay and Kafka variables become Implemented; the testing section covers Kafka.
  - README: Kafka in compose.
- **Deployment (outside this repo):** on Shrine, `KAFKA_BROKERS` must come from the `infra` team's shared Kafka resource (`resource.kafka.bootstrapServers`) once `infra` lists `aura` in its `access` (#199). Until then the relay keeps backing off, organizers keep working, and messages wait in the outbox.
