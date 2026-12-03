# Graceful shutdown specification delta

## Purpose

Define what Event Service does when it is asked to stop, so a deploy or restart neither cuts requests in progress nor loses the spans still waiting to be exported (epic #56, ADR-012).

## ADDED Requirements

### Requirement: Requests in progress finish before the server stops
On SIGTERM or Ctrl-C, Event Service SHALL stop accepting new connections and SHALL let every request in progress finish and get its response before the server stops. Requests are still limited by `HTTP_REQUEST_TIMEOUT_MS`.

#### Scenario: Request in progress
- **WHEN** a request is being handled and the service is asked to stop
- **THEN** that request gets its normal response, and the server stops after it

#### Scenario: No request in progress
- **WHEN** the service is idle and is asked to stop
- **THEN** the server stops at once

### Requirement: Spans are flushed before exit
After the server stops, Event Service SHALL export the spans still queued before it exits, waiting at most `OTEL_EXPORTER_OTLP_TIMEOUT_MS` for the collector.

#### Scenario: Span of the last request
- **WHEN** a request ends and the service shuts down at once, long before `OTEL_TRACES_EXPORT_INTERVAL_MS`
- **THEN** the collector receives that request's span before shutdown returns

#### Scenario: Collector unreachable at shutdown
- **WHEN** spans are queued, the collector is unreachable, and the service shuts down
- **THEN** shutdown returns within about `OTEL_EXPORTER_OTLP_TIMEOUT_MS`
