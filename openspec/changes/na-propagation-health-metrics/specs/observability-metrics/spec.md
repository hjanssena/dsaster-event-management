# observability-metrics Specification

## Purpose

Define the propagation health, process, and build metrics Event Service exports over OTLP/HTTP so Prometheus can monitor and alert on stalled outbox delivery or event publication (epic #56, issue #54, ADR-012).

## Requirements

### Requirement: Metrics are exported over OTLP/HTTP when an endpoint is set
When `OTEL_EXPORTER_OTLP_ENDPOINT` is set, Event Service SHALL periodically export its metrics as OTLP/HTTP protobuf (`POST <endpoint>/v1/metrics`, `Content-Type: application/x-protobuf`) every `OTEL_METRICS_EXPORT_INTERVAL_MS`. Every exported metric batch SHALL carry the resource attribute `service.name` set to `OTEL_SERVICE_NAME`.

#### Scenario: Periodic export to collector
- **WHEN** `OTEL_EXPORTER_OTLP_ENDPOINT` points to a collector and `OTEL_SERVICE_NAME` is `event-management`
- **THEN** within `OTEL_METRICS_EXPORT_INTERVAL_MS` the collector receives `POST /v1/metrics` as `application/x-protobuf` with resource `service.name` `event-management`

### Requirement: No reader and no gauge SQL query without an endpoint
When `OTEL_EXPORTER_OTLP_ENDPOINT` is not set, Event Service SHALL NOT start a metric reader, SHALL NOT attempt any OTLP connection for metrics, and SHALL NOT execute the propagation health gauge SQL query.

#### Scenario: Endpoint unset
- **WHEN** Event Service runs without `OTEL_EXPORTER_OTLP_ENDPOINT`
- **THEN** no `/v1/metrics` request is sent and the metrics reader is inactive

### Requirement: Propagation health gauges reflect outbox backlog and due events
On each export cycle, Event Service SHALL read `outbox.unsent`, `outbox.oldest_unsent.age` (seconds, `0` when no unsent rows exist), and `publish_job.due` (scheduled unpublished events whose visibility moment has passed) in a single SQL query.

#### Scenario: Kafka outage followed by delivery
- **WHEN** 2 unsent rows wait in `outbox` during a Kafka outage
- **THEN** the export reports `outbox.unsent = 2` and `outbox.oldest_unsent.age > 0`
- **AND** after the outbox relay delivers both rows to Kafka, a subsequent export reports `outbox.unsent = 0` and `outbox.oldest_unsent.age = 0`

#### Scenario: Due unpublished event
- **WHEN** 1 scheduled event is past its visibility moment and not yet published
- **THEN** the export reports `publish_job.due = 1`

### Requirement: Publish job counter tracks published events
Each event published by the scheduled publish job SHALL increment the `publish_job.events.published` counter by `1`.

#### Scenario: Publishing a batch of three events
- **WHEN** the publish job publishes 3 due events in a run
- **THEN** `publish_job.events.published` increases by `3`

### Requirement: Process and build metrics are exported
Each export SHALL include `service.info` with value `1` and attribute `service.version` set to the crate version (`CARGO_PKG_VERSION`). On Linux systems with `/proc/self`, each export SHALL also include `process.cpu.time` (seconds, with `cpu.mode` `user` and `system`) and `process.memory.usage` (resident memory in bytes).

#### Scenario: Build info and process metrics
- **WHEN** a metric batch is exported
- **THEN** it contains `service.info = 1` with `service.version` equal to the crate version
- **AND** on Linux it contains `process.cpu.time` and `process.memory.usage`

### Requirement: Strict cardinality and no duplicates of Tempo span metrics
No metric attribute SHALL contain an identifier (`event`, `event_id`, `organizer`, `organizer_id`, `venue`, `venue_id`, `key`, `outbox_id`). Event Service SHALL NOT export an HTTP request duration histogram or outbox sent/failed counters.

#### Scenario: Exported series carry no identifiers or duplicates
- **WHEN** events are published and relayed and a metric batch is exported
- **THEN** no exported data point carries any identifier attribute
- **AND** no HTTP request duration histogram or outbox sent/failed counter is present

### Requirement: Failed exports retry and shutdown flushes
Failed metric exports SHALL retry according to ADR-008 (`RETRY_MAX_ATTEMPTS`, `RETRY_BASE_DELAY_MS`, `RETRY_MAX_DELAY_MS`), bounded per attempt by `OTEL_EXPORTER_OTLP_TIMEOUT_MS`. On graceful shutdown, Event Service SHALL flush pending metrics within `OTEL_EXPORTER_OTLP_TIMEOUT_MS`.

#### Scenario: Collector returns 503 then 200
- **WHEN** the collector answers the first `POST /v1/metrics` with `503` and the next with `200`
- **THEN** the retry succeeds and the metrics arrive at the collector
