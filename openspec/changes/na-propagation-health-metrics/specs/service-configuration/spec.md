# service-configuration Delta Specification

## ADDED Requirements

### Requirement: Metrics export interval is a positive integer
`OTEL_METRICS_EXPORT_INTERVAL_MS` SHALL default to `60000` milliseconds and SHALL be a positive integer. When it is `0` or not a positive integer, Event Service SHALL refuse to start and SHALL name `OTEL_METRICS_EXPORT_INTERVAL_MS` with every other invalid variable.

#### Scenario: Default metrics export interval
- **WHEN** Event Service starts without `OTEL_METRICS_EXPORT_INTERVAL_MS` set
- **THEN** it uses `60000` milliseconds as the metrics export interval

#### Scenario: Zero metrics export interval
- **WHEN** Event Service starts with `OTEL_METRICS_EXPORT_INTERVAL_MS=0`
- **THEN** it refuses to start and names `OTEL_METRICS_EXPORT_INTERVAL_MS`
