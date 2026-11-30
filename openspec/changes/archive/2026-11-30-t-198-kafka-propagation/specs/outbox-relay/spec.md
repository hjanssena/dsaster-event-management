# Outbox relay specification delta

## Purpose

Define how outbox rows reach Kafka: one sender at a time, in order, keyed by event, marked sent only after Kafka confirms, and resuming in order after an outage (C6, ADR-004, ADR-008, ADR-009).

## ADDED Requirements

### Requirement: Messages on the topic
The relay SHALL send each unsent outbox row to `KAFKA_EVENTS_TOPIC` with the row's `event_id` as the key and the row's payload, the contract's message envelope, as the JSON value.

#### Scenario: One published event
- **WHEN** an event is published and the relay runs
- **THEN** the topic holds one message keyed by the event id whose value has `type` `EventPublished`, `event_id`, `version`, `occurred_at` and the full `event`

### Requirement: Rows sent in order and marked after acknowledgement
A relay run SHALL read up to `OUTBOX_RELAY_BATCH_SIZE` unsent rows in `id` order, send them in that order, and set `sent_at` only on rows Kafka acknowledged. A row already sent SHALL NOT be sent again by a later run.

#### Scenario: Several versions of one event
- **WHEN** an event is published and then edited twice before the relay runs
- **THEN** the topic holds its versions in increasing order, and every row has `sent_at` set

#### Scenario: Batch size
- **WHEN** 5 rows are unsent and `OUTBOX_RELAY_BATCH_SIZE` is 2
- **THEN** one run sends 2 rows, and the relay sends all 5 without waiting `OUTBOX_RELAY_INTERVAL_MS` between full batches

### Requirement: One relay sends at a time
A relay run SHALL start a transaction with `pg_try_advisory_xact_lock` on a fixed lock id. A run that does not get the lock SHALL read and send nothing.

#### Scenario: Another instance is relaying
- **WHEN** a relay run starts while another transaction holds the relay lock
- **THEN** the run sends nothing and every row stays unsent

#### Scenario: Two relays at once
- **WHEN** two relay runs start at the same time with unsent rows of one event
- **THEN** each row reaches the topic in version order, and no version is sent by both

### Requirement: Failure stops the batch
When Kafka does not acknowledge a row within `KAFKA_MESSAGE_TIMEOUT_MS`, the run SHALL mark the rows acknowledged before it as sent, leave that row and every later row unsent, and send none of the later rows.

#### Scenario: Third row fails
- **WHEN** a batch of 5 rows is sent and Kafka rejects the third
- **THEN** rows 1 and 2 have `sent_at`, and rows 3 to 5 are unsent and were not sent

### Requirement: Backoff after failures
After a failed run, the relay SHALL wait twice as long as before, starting from `OUTBOX_RELAY_INTERVAL_MS` and never longer than `OUTBOX_RELAY_MAX_BACKOFF_MS`, and SHALL return to `OUTBOX_RELAY_INTERVAL_MS` after a successful run.

#### Scenario: Repeated failures
- **WHEN** runs fail repeatedly with `OUTBOX_RELAY_INTERVAL_MS` 1000 and `OUTBOX_RELAY_MAX_BACKOFF_MS` 5000
- **THEN** the waits are 2000, 4000, 5000 and 5000 ms, and 1000 ms after the next success

### Requirement: Kafka outages do not stop organizers
While Kafka cannot be reached, organizer requests SHALL keep succeeding, and their messages SHALL wait in the outbox. When Kafka returns, the waiting messages SHALL be delivered in order.

#### Scenario: Edits during an outage
- **WHEN** Kafka is unreachable while an organizer edits a published event twice, and Kafka then returns
- **THEN** both edits got `200`, and the topic receives both versions in order

### Requirement: Idempotent producer
The producer SHALL be idempotent with `acks=all`, so its own retries neither duplicate nor reorder messages within a partition.

#### Scenario: Producer settings
- **WHEN** the producer is created from the configuration
- **THEN** it has `enable.idempotence=true`, `acks=all` and `message.timeout.ms` equal to `KAFKA_MESSAGE_TIMEOUT_MS`
