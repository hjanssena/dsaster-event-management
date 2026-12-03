# Observability traces specification delta

## ADDED Requirements

### Requirement: Spans are exported when an endpoint is set
When `OTEL_EXPORTER_OTLP_ENDPOINT` is set, Event Service SHALL send its ended spans in batches as OTLP/HTTP protobuf (`POST <endpoint>/v1/traces`, `Content-Type: application/x-protobuf`), at least every `OTEL_TRACES_EXPORT_INTERVAL_MS`. Every span SHALL carry the resource attribute `service.name` set to `OTEL_SERVICE_NAME`.

#### Scenario: One request
- **WHEN** the endpoint is a collector, `OTEL_SERVICE_NAME` is `event-management`, and a client reads an event with `traceparent` trace id `4bf92f3577b34da6a3ce929d0e0e4736`
- **THEN** within `OTEL_TRACES_EXPORT_INTERVAL_MS` the collector receives `POST /v1/traces` as `application/x-protobuf`, holding a span of that trace whose resource has `service.name` `event-management`

#### Scenario: Endpoint with a trailing slash
- **WHEN** `OTEL_EXPORTER_OTLP_ENDPOINT` ends with `/`
- **THEN** spans are still sent to `/v1/traces` on that host, without a double slash

### Requirement: No export without an endpoint
When `OTEL_EXPORTER_OTLP_ENDPOINT` is not set, Event Service SHALL NOT export spans or attempt any connection for them, even when the SDK's own endpoint variables are set. Trace ids SHALL still propagate to log lines.

#### Scenario: Endpoint not set
- **WHEN** Event Service handles requests without `OTEL_EXPORTER_OTLP_ENDPOINT`, and `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT` points to a collector
- **THEN** the collector receives nothing, and the request lines still have their `trace_id`

### Requirement: The server span describes the request
Each request except `/health` SHALL produce one exported span of kind server, named `<METHOD> <route template>` (only the method for an unmatched route). It SHALL have `http.request.method`, `http.route` when a route matched, and `http.response.status_code`. Its parent SHALL be the span that `traceparent` names. A `5xx` SHALL give the span an error status.

#### Scenario: Read with traceparent
- **WHEN** a client reads an event with `traceparent: 00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01`
- **THEN** the exported span has kind server, name `GET /api/v1/events/:id`, trace id `4bf92f3577b34da6a3ce929d0e0e4736`, parent span id `00f067aa0ba902b7`, `http.request.method` `GET`, `http.route` `/api/v1/events/:id` and `http.response.status_code` 200, and no error status

#### Scenario: Server error
- **WHEN** a request is cut at `HTTP_REQUEST_TIMEOUT_MS` and answered with `503`
- **THEN** its exported span has `http.response.status_code` 503 and an error status

#### Scenario: Health check
- **WHEN** a client sends `GET /health`
- **THEN** no span is exported for it

### Requirement: Every new trace is sampled and a caller's decision is kept
Event Service SHALL export the spans of every request that starts a new trace and of every request whose `traceparent` is sampled (trace flags `01`). It SHALL NOT export the spans of a request whose `traceparent` is not sampled (trace flags `00`).

#### Scenario: New trace
- **WHEN** a client sends a request without `traceparent`
- **THEN** its server span is exported

#### Scenario: Caller did not sample
- **WHEN** a client sends a request with a valid `traceparent` with trace flags `00`
- **THEN** no span of that trace is exported, and its lines still have the caller's trace id

### Requirement: The SDK's own variables have no effect
Export SHALL be configured only by Event Service's variables. The OpenTelemetry SDK's own variables for the sampler (`OTEL_TRACES_SAMPLER`, `OTEL_TRACES_SAMPLER_ARG`), enablement (`OTEL_SDK_DISABLED`), the batch processor (`OTEL_BSP_*`), resource attributes (`OTEL_RESOURCE_ATTRIBUTES`), span limits (`OTEL_SPAN_*_LIMIT`) and the per-signal endpoint, timeout and protocol (`OTEL_EXPORTER_OTLP_TRACES_*`) SHALL NOT change what is exported, where, or when.

#### Scenario: SDK variables set
- **WHEN** the process runs with `OTEL_TRACES_SAMPLER=always_off`, `OTEL_SDK_DISABLED=true`, `OTEL_BSP_SCHEDULE_DELAY=600000`, `OTEL_RESOURCE_ATTRIBUTES=service.name=other`, `OTEL_SPAN_ATTRIBUTE_COUNT_LIMIT=0` and `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT` pointing elsewhere, and its own endpoint points to a collector
- **THEN** the collector still receives the request's span within `OTEL_TRACES_EXPORT_INTERVAL_MS`, with `service.name` from `OTEL_SERVICE_NAME` and its `http.*` attributes

### Requirement: Export never affects a request
A collector that is unreachable, slow or failing SHALL NOT change any response status, body or response time. Spans SHALL wait in a queue of at most `OTEL_TRACES_EXPORT_MAX_QUEUE_SIZE` spans, and spans that do not fit SHALL be dropped.

#### Scenario: Collector unreachable
- **WHEN** the endpoint is an address where nothing listens and an organizer creates an event
- **THEN** the response is `201`

#### Scenario: Collector slower than the timeout
- **WHEN** the collector takes longer than `OTEL_EXPORTER_OTLP_TIMEOUT_MS` to answer and a client sends several requests
- **THEN** each response arrives as fast as without export

#### Scenario: Queue full
- **WHEN** the collector does not answer, `OTEL_TRACES_EXPORT_MAX_QUEUE_SIZE` is 2, and a client sends 20 requests
- **THEN** every request is answered normally

### Requirement: Failed exports are retried as other outgoing calls
A failed export SHALL be retried up to `RETRY_MAX_ATTEMPTS` attempts in all, waiting with exponential backoff from `RETRY_BASE_DELAY_MS` up to `RETRY_MAX_DELAY_MS` (ADR-008). Each attempt SHALL be limited to `OTEL_EXPORTER_OTLP_TIMEOUT_MS`.

#### Scenario: Collector fails once
- **WHEN** the collector answers the first export with `503` and the next with `200`
- **THEN** the span is delivered by the second attempt

### Requirement: Export configuration is validated
`OTEL_EXPORTER_OTLP_ENDPOINT`, when set, SHALL be an `http://` URL with a host. `OTEL_SERVICE_NAME` SHALL NOT be empty. `OTEL_EXPORTER_OTLP_TIMEOUT_MS`, `OTEL_TRACES_EXPORT_INTERVAL_MS`, `OTEL_TRACES_EXPORT_MAX_QUEUE_SIZE` and `OTEL_TRACES_EXPORT_BATCH_SIZE` SHALL be positive integers, and the batch size SHALL NOT be greater than the queue size. Otherwise Event Service SHALL refuse to start, naming every invalid variable.

#### Scenario: Defaults
- **WHEN** Event Service starts without any of these variables
- **THEN** nothing is exported, the service name is `event-management`, the timeout is 10000 ms, the interval 5000 ms, the queue 2048 spans and the batch 512 spans

#### Scenario: Not an http URL
- **WHEN** Event Service starts with `OTEL_EXPORTER_OTLP_ENDPOINT` set to `observability.alloy:4318` or to `https://collector:4318`
- **THEN** it refuses to start and names `OTEL_EXPORTER_OTLP_ENDPOINT`

#### Scenario: Zero interval
- **WHEN** Event Service starts with `OTEL_TRACES_EXPORT_INTERVAL_MS=0`
- **THEN** it refuses to start and names `OTEL_TRACES_EXPORT_INTERVAL_MS`

#### Scenario: Batch larger than the queue
- **WHEN** Event Service starts with `OTEL_TRACES_EXPORT_BATCH_SIZE=1000` and `OTEL_TRACES_EXPORT_MAX_QUEUE_SIZE=100`
- **THEN** it refuses to start and names both variables

#### Scenario: Empty service name
- **WHEN** Event Service starts with `OTEL_SERVICE_NAME` set to an empty string
- **THEN** it refuses to start and names `OTEL_SERVICE_NAME`
