# Design — Propagation Health Metrics (#54)

## Architecture & Module Boundaries

- **`src/config.rs`**: adds `MetricsExportConfig { endpoint, service_name, timeout, interval }` to `AppConfig`. `OTEL_EXPORTER_OTLP_ENDPOINT`, `OTEL_SERVICE_NAME`, and `OTEL_EXPORTER_OTLP_TIMEOUT_MS` are read once in `AppConfig::from_lookup` and shared between `trace_export` and `metrics_export`. `OTEL_METRICS_EXPORT_INTERVAL_MS` defaults to `60_000` ms and refuses to start on `0` or non-positive values.
- **`src/repository/propagation_repo.rs`**: adds `PropagationHealth` and `health_snapshot(visibility_lead_days)` executing one SQL query with three scalar subqueries (`outbox.unsent`, `outbox.oldest_unsent.age`, `publish_job.due`). The `publish_job.due` predicate matches `publish_next_due` (`make_interval(hours => 24 * $1)`).
- **`src/metrics.rs`**:
  - Owns `SdkMeterProvider` via `Metrics` (no global meter state, keeping parallel tests isolated).
  - Reuses `telemetry::retry_policy` and `telemetry::resource` so retries follow ADR-008 and `service.name` matches traces.
  - Uses `opentelemetry_otlp::MetricExporter` over `http-proto` (`reqwest-blocking-client`, `http://` only) with `PeriodicReader` running on its own OS thread.
  - Registers one multi-instrument callback via `meter.register_callback(&[...], ...)` so each export cycle executes `health_snapshot` exactly once via `tokio::runtime::Handle::block_on`. Database errors are logged at `WARN` and skip observation for that tick.
  - Exposes `PublishMetrics` (a lightweight cloneable handle holding `Option<Counter<u64>>`) passed into `publish_job::spawn`, `publish_job::run_once`, and `publish_job::drain`. When no endpoint is configured (or in unit tests via `PublishMetrics::noop()`), recording is a no-op.
  - Reads `/proc/self/stat` (fields `utime`/`stime` after the final `')'`, divided by `AT_CLKTCK` from `/proc/self/auxv` with fallback `100.0`) for `process.cpu.time` (`cpu.mode = "user" | "system"`) and `/proc/self/status` (`VmRSS:` kB * 1024) for `process.memory.usage`. On non-Linux hosts where `/proc/self` is absent, both readers return `None` cleanly.
  - Emits `service.info = 1` with `service.version = env!("CARGO_PKG_VERSION")`.
- **`src/main.rs`**:
  - Initializes `metrics::init(...)` after `db::connect` and `Migrator::up` (inside Tokio so `Handle::current()` is available).
  - Passes `metrics.publish_handle()` to `publish_job::spawn`.
  - Flushes `metrics.shutdown()` alongside `telemetry.shutdown()` on a blocking thread during graceful shutdown, each bounded by `OTEL_EXPORTER_OTLP_TIMEOUT_MS`.
