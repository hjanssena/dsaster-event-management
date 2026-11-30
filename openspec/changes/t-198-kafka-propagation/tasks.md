# Tasks

Each task is one commit, in the message given. Each task's tests must pass before its commit. The change folder is committed with task 1.1. Database tests need `event-db` running and `TEST_DATABASE_URL` set; Kafka tests need `kafka` running and `TEST_KAFKA_BROKERS` set (ADR-011).

## 1. Publish job

- [x] 1.1 Move the outbox write in `update_event` into a shared `write_outbox`, and make `active_zones` `pub(crate)` (design §2).
  - Add `src/repository/propagation_repo.rs` with `publish_next_due` and `purge_expired_keys`.
  - Add `src/service/publish_job.rs` with `drain` and `spawn` (design §3), and spawn the job in `main.rs`.
  - Verify with `tests/publish_job_test.rs`, one test per scenario:
    - `event-publication`: due event published with `EventPublished` equal to `GET /{id}`; not yet visible, draft and already-published left alone; late event published; a batch of 2 out of 5 drained without waiting; two concurrent drains over 10 events, each published once
    - `idempotent-create`: purge
  - The existing request-publication tests must still pass unchanged.
  - Commit `feat(T-198): publish events at their visibility moment with a scheduled job`.

## 2. Kafka producer and development broker

- [x] 2.1 Add `rdkafka` 0.40 (`cmake-build`, `tokio`, default features off except `libz`) and `src/service/event_publisher.rs` with `EventPublisher`, `KafkaPublisher` and `client_config` (design §1).
  - Add the `kafka` service to `docker-compose.yml`, with `KAFKA_BROKERS` on `event-api` (design §4).
  - Add `cmake g++ make` to the Dockerfile builder stage.
  - Add the Kafka service and `TEST_KAFKA_BROKERS` to the CI `test` job.
  - Add `tests/common/kafka.rs` (design §5).
  - Verify with:
    - a unit test of `client_config` ("Idempotent producer")
    - a test that a `KafkaPublisher` delivers a keyed message the test consumer reads back
    - a test that `test_brokers()` fails with the instructions when the variable is unset (lookup function)
    - a check that `docker compose config` parses
  - Commit `build(T-198): add an idempotent Kafka producer and a development broker`.

## 3. Outbox relay

- [ ] 3.1 Add `relay_batch` with the advisory lock to `PropagationRepository`, and `src/service/outbox_relay.rs` with `Backoff` and `spawn` (design §2, §3). Spawn the relay in `main.rs`.
  - Verify with unit tests for `Backoff` ("Repeated failures": 2000, 4000, 5000, 5000, then 1000).
  - Verify with `tests/outbox_relay_test.rs`, one test per `outbox-relay` scenario:
    - one published event
    - several versions of one event
    - batch size
    - another instance relaying (lock held)
    - two relays at once
    - third row fails (`FailOn` wrapper)
    - edits during an outage
    - the `test-infrastructure` topic-per-test scenario
  - Commit `feat(T-198): relay outbox messages to Kafka under an advisory lock`.

## 4. Docs

- [ ] 4.1 Update AGENTS.md:
  - mark the `EVENT_PUBLISH_JOB_*`, `OUTBOX_RELAY_*` and `KAFKA_*` variables Implemented
  - Commands: `docker compose up -d event-db kafka`
  - Testing: `TEST_KAFKA_BROKERS`, `tests/common/kafka.rs`, the job and relay tests
  - Layout: the new modules
  - Update the README (Kafka in compose, `TEST_KAFKA_BROKERS`) and `.env.example` (`KAFKA_BROKERS`, test variable note).
  - Commit `docs(T-198): document the publish job, the relay and Kafka`.

## 5. Integration checks

- [ ] 5.1 Run `cargo fmt --all -- --check`, `cargo lint` and `cargo test` with `event-db` and `kafka` running and both test variables set. Run `openspec validate t-198-kafka-propagation --strict`. Confirm:
  - `openapi.yml` is unchanged
  - only the files in proposal.md (Impact) changed
  - `docker build .` succeeds
  - Start the service against Postgres and the local Kafka. Create, price (fixture venue via SQL), window and schedule an event inside the lead time, and read `events.lifecycle` with `kafka-console-consumer.sh` to see its `EventPublished`.
  - Record the results in `validation.md` and mark the tasks done.
  - Commit `chore(T-198): record propagation validation`.
