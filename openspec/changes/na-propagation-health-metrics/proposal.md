# NA: Propagation health metrics in Prometheus (observability 5/6)

GitHub issue #54, the fifth slice of epic #56. It builds on #51 (#62) and #53 (#66).

## Why

Spans show what ran, not what stopped running. If the outbox relay stalls during a Kafka outage or the scheduled publish job stops advancing due events, no spans are produced and alerts built only on Tempo span metrics cannot see the backlog growing.

In addition, the Shrine platform runs without cAdvisor, so process CPU and memory usage must be reported by the service itself alongside its build version.

## What Changes

- **Metrics export over OTLP/HTTP (protobuf).** When `OTEL_EXPORTER_OTLP_ENDPOINT` is set, Event Service exports metrics periodically to `<endpoint>/v1/metrics` every `OTEL_METRICS_EXPORT_INTERVAL_MS` (default `60000`). Alloy forwards them to Prometheus.
- **No reader and no SQL query without an endpoint.** When `OTEL_EXPORTER_OTLP_ENDPOINT` is not set, no periodic reader is installed, no OTLP connection is attempted, and no gauge SQL query runs.
- **New variable, read only in `src/config.rs`:**
  - `OTEL_METRICS_EXPORT_INTERVAL_MS` (default `60000`): milliseconds between metric exports. Must be a positive integer; `0` or invalid values refuse to start.
- **Propagation health gauges**, read on each export by **one small SQL query** (`PropagationRepository::health_snapshot`):
  - `outbox.unsent`: count of rows in `outbox` with `sent_at IS NULL`.
  - `outbox.oldest_unsent.age`: age in seconds of the oldest unsent outbox row (`0` when there are none).
  - `publish_job.due`: count of `Scheduled` events whose visibility moment has passed (`published_at IS NULL AND sale_starts_at <= now() + lead`).
- **Publish counter**:
  - `publish_job.events.published`: incremented by 1 for each event published by `publish_job::drain`.
- **Process and build metrics**:
  - `process.cpu.time` (seconds, `cpu.mode` = `user` | `system`) read from `/proc/self/stat`.
  - `process.memory.usage` (bytes) read from `/proc/self/status` (`VmRSS`).
  - `service.info` (`1`) with attribute `service.version` set to `CARGO_PKG_VERSION`.
- **Cardinality rule**: no metric attribute holds an identifier (`event`, `event_id`, `organizer`, `organizer_id`, `venue`, `venue_id`, `key`, `outbox_id`).
- **No duplicates of Tempo span metrics**: no HTTP request duration histogram, and no outbox sent/failed counters.
- **Graceful shutdown**: `Metrics::shutdown` flushes the final metric batch on shutdown alongside `Telemetry::shutdown`, bounded by `OTEL_EXPORTER_OTLP_TIMEOUT_MS`.
- **Test helper**: extend `tests/common/otlp_stub.rs` to accept and decode `POST /v1/metrics` (`ExportMetricsServiceRequest`).
- **Docs**: amend ADR-012 with the metric set and cardinality rule; document `OTEL_METRICS_EXPORT_INTERVAL_MS` in ADR-006, `.env.example`, and `AGENTS.md`.

## Capabilities

### New Capabilities

- `observability-metrics`: periodic OTLP/HTTP export of propagation health gauges, publish job counter, process CPU/memory usage, and `service.info`, with strict cardinality and non-duplication rules.

### Modified Capabilities

- `service-configuration`: adds `OTEL_METRICS_EXPORT_INTERVAL_MS` (positive integer, default `60000`).

## Impact

- **Code:**
  - `Cargo.toml` and `Cargo.lock`: enable `"metrics"` feature on existing `opentelemetry`, `opentelemetry_sdk`, `opentelemetry-otlp`, and dev-dependency `opentelemetry-proto`. No new crates are added.
  - `src/config.rs`: `MetricsExportConfig` and `OTEL_METRICS_EXPORT_INTERVAL_MS`.
  - `src/repository/propagation_repo.rs`: `PropagationHealth` and `health_snapshot`.
  - `src/telemetry.rs`: expose `pub(crate)` `retry_policy` and `resource` helpers for reuse.
  - `src/metrics.rs`: `Metrics`, `PublishMetrics`, OTLP metric exporter, single-query gauge callback, `/proc/self` readers, and `service.info`.
  - `src/service/publish_job.rs`: accept `&PublishMetrics` / `PublishMetrics` and increment `publish_job.events.published`.
  - `src/main.rs` and `src/lib.rs`: initialize `Metrics` after DB connect, wire `PublishMetrics` into `publish_job::spawn`, flush on shutdown.
- **Tests:**
  - `tests/common/otlp_stub.rs`: decode `/v1/metrics` and expose metric inspection helpers.
  - `tests/metrics_export_test.rs`: end-to-end wire tests against real Postgres, real Kafka, and `OtlpStub`.
  - Unit tests in `src/config.rs` and `src/metrics.rs`.
- **API:** no change. `openapi.yml` stays untouched.
- **Docs:** ADR-006, ADR-012, `.env.example`, and `AGENTS.md`.
