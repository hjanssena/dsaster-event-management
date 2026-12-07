# observability-traces Specification

## Purpose

Define the trace context of the work Event Service does, so its logs and spans join the trace Traefik starts for each request (W3C Trace Context, epic #56, ADR-012).

## Requirements

### Requirement: A request continues the caller's trace
When a request carries a valid W3C `traceparent` header, Event Service SHALL handle it in a server span of that trace. The span SHALL be a child of the span `traceparent` names, with a span id of its own.

#### Scenario: Request from Traefik
- **WHEN** a client sends a request with `traceparent: 00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01`
- **THEN** its `request received` and `request completed` lines have `trace_id` `4bf92f3577b34da6a3ce929d0e0e4736` and the same `span_id`, which is not `00f067aa0ba902b7`

#### Scenario: Caller did not sample the trace
- **WHEN** a request carries a valid `traceparent` with trace flags `00`
- **THEN** its lines still have the trace id from `traceparent`

### Requirement: A request without a valid trace context starts a new trace
When a request has no `traceparent`, or one that is not valid W3C Trace Context, Event Service SHALL handle it in a new trace, and SHALL answer it exactly as it would without tracing.

#### Scenario: No traceparent
- **WHEN** two clients each send a request without `traceparent`
- **THEN** each request's lines have a `trace_id` of 32 lowercase hex digits, not all zero, and the two trace ids differ

#### Scenario: Invalid traceparent
- **WHEN** a client reads an event with `traceparent: not-a-trace`
- **THEN** it gets the same status and body as without the header, and its lines have a new valid `trace_id`

### Requirement: Log lines carry the ids of their span
A log line written while a traced span is active SHALL carry that span's `trace_id` (32 lowercase hex digits) and `span_id` (16 lowercase hex digits) as top-level keys. A line written outside any traced span SHALL have neither key.

#### Scenario: Line written by a handler
- **WHEN** code inside a request logs a record while handling a request with trace id `4bf92f3577b34da6a3ce929d0e0e4736`
- **THEN** that line has `trace_id` `4bf92f3577b34da6a3ce929d0e0e4736` and the request's `span_id`

#### Scenario: Line outside a span
- **WHEN** code logs a record outside any request or span, as at startup
- **THEN** the line has neither `trace_id` nor `span_id`

### Requirement: Log level does not decide the trace
`LOG_LEVEL` SHALL filter only which lines are written. It SHALL NOT change whether a request gets a server span or which trace it belongs to.

#### Scenario: Requests at a quiet level
- **WHEN** `LOG_LEVEL` is `warn` and a request with `traceparent` trace id `4bf92f3577b34da6a3ce929d0e0e4736` logs a `WARN` record
- **THEN** that record's line has `trace_id` `4bf92f3577b34da6a3ce929d0e0e4736`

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

### Requirement: Each Venue Service attempt runs in a client span
Every attempt to call Venue Service, retries included, SHALL run in its own span of kind client, a child of the request's span. It SHALL be named `GET <URL template>`, where the template is `/venues/{id}` or `/venues/{id}/map`. It SHALL have:
- `http.request.method`, `url.template`, `server.address`, `server.port` and `peer.service` `venue-service`
- `http.request.resend_count` on a retry (1 for the second attempt)
- `http.response.status_code` when Venue Service answered
- `error.type` when the attempt got no usable answer, with the values of the `error` field of `venue call finished`

The span SHALL have an error status when the attempt is retried or fails, and no error status when it succeeds or Venue Service gives a final answer (such as `404`). It SHALL NOT contain the token, the query string or any body.

#### Scenario: Venue save
- **WHEN** an organizer saves a venue with `traceparent` trace id `4bf92f3577b34da6a3ce929d0e0e4736`, and Venue Service answers the venue and its map with `200`
- **THEN** two client spans of that trace are exported, `GET /venues/{id}` and `GET /venues/{id}/map`, both children of the request's span, with `peer.service` `venue-service`, `http.response.status_code` 200 and no error status

#### Scenario: Retried attempt
- **WHEN** Venue Service answers the venue request with `503` and then with `200`
- **THEN** two `GET /venues/{id}` spans are exported: the first with `http.response.status_code` 503 and an error status, the second with `http.request.resend_count` 1 and no error status

#### Scenario: No answer
- **WHEN** nothing listens at `VENUE_SERVICE_URL` and an organizer saves a venue
- **THEN** each attempt's span has `error.type` `connection`, no `http.response.status_code`, and an error status

#### Scenario: Final answer
- **WHEN** Venue Service answers the venue request with `404`
- **THEN** that attempt's span has `http.response.status_code` 404 and no error status

### Requirement: Venue Service requests carry the attempt's trace context
Each request to Venue Service SHALL carry a W3C `traceparent` with the request's trace id, the span id of its attempt span and the request's sampling decision, and SHALL carry `tracestate` when the trace has one.

#### Scenario: Venue save with traceparent
- **WHEN** an organizer saves a venue with `traceparent` trace id `4bf92f3577b34da6a3ce929d0e0e4736`
- **THEN** both requests Venue Service receives carry that trace id, each with the span id of its own attempt (the `span_id` of that attempt's log lines)

#### Scenario: Retry
- **WHEN** Venue Service answers the venue request with `503` and then with `200`
- **THEN** the two requests carry the same trace id and different span ids

#### Scenario: Caller did not sample
- **WHEN** the save request's `traceparent` has trace flags `00`
- **THEN** the requests to Venue Service carry the caller's trace id with trace flags `00`

#### Scenario: Trace state
- **WHEN** the save request carries `tracestate: vendor=value` with its `traceparent`
- **THEN** the requests to Venue Service carry `tracestate: vendor=value`

### Requirement: Outbox rows keep the trace context of their writer
When Event Service writes an outbox row inside a traced span, the row SHALL store that span's W3C trace context in `trace_context`: its `traceparent`, and its `tracestate` when there is one. For an edit, that span is the request's server span. For an event the publish job publishes, it is the job run's span. A row written outside any traced span SHALL have a `NULL` `trace_context`.

#### Scenario: Edit with traceparent
- **WHEN** an organizer edits a published event with `traceparent: 00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01`
- **THEN** the new outbox row's `traceparent` has trace id `4bf92f3577b34da6a3ce929d0e0e4736` and the `span_id` of that request's `request completed` line

#### Scenario: Published by the job
- **WHEN** the publish job publishes a due event
- **THEN** the event's `EventPublished` row has the trace id of the job run's `Published event … at its visibility moment` line

#### Scenario: Written outside a trace
- **WHEN** an event is published with no subscriber installed
- **THEN** its outbox row has a `NULL` `trace_context`

### Requirement: Background runs start their own traces
Each publish job run SHALL run in a root span named `publish job`. Each outbox relay run that reads at least one unsent row SHALL run in a root span named `outbox relay`. A relay run that reads no rows, or does not get the relay lock, SHALL create no span. A relay run whose batch stops at a failed row SHALL have an error status.

#### Scenario: Job run
- **WHEN** a publish job run publishes a due event while spans are exported
- **THEN** the collector receives one root span `publish job` whose trace id is the event's row's trace id

#### Scenario: Idle relay run
- **WHEN** a relay run finds no unsent rows while spans are exported
- **THEN** the collector receives no span from it

#### Scenario: Relay run with rows
- **WHEN** a relay run sends two rows while spans are exported
- **THEN** the collector receives exactly one `outbox relay` span, a root, with no error status

### Requirement: Each sent row runs in a producer span
The relay SHALL send each row in a span of kind producer named `send <topic>`, with `messaging.system` `kafka`, `messaging.operation.type` `send`, `messaging.destination.name` (the topic), `messaging.kafka.message.key` (the event id) and `outbox.id`. When Kafka acknowledges the row, the span SHALL have `messaging.destination.partition.id` and `messaging.kafka.offset`. When the send fails, it SHALL have `error.type` (the Kafka error code) and an error status. Its parent SHALL be the row's stored context, with a link to the relay run's span. A row without stored context SHALL be a child of the relay run's span.

#### Scenario: Edit then relay
- **WHEN** an organizer edits a published event with trace id `4bf92f3577b34da6a3ce929d0e0e4736` and the relay sends the row while spans are exported
- **THEN** the producer span has that trace id, the request's server span as its parent, a link to the `outbox relay` span, the messaging attributes, a partition and an offset, and no error status

#### Scenario: Unreachable broker
- **WHEN** the relay sends a row while Kafka cannot be reached
- **THEN** the producer span has `error.type` `MessageTimedOut`, an error status, and no offset

#### Scenario: Row without trace context
- **WHEN** the relay sends a row whose `trace_context` is `NULL`
- **THEN** the producer span is a child of the `outbox relay` span

### Requirement: Kafka messages carry the row's trace context
A message sent from a row with a stored context SHALL carry a `traceparent` header with the row's trace id and sampling flag and the producer span's id, and a `tracestate` header when the row has one. A message from a row without stored context SHALL carry neither header. The key and value SHALL be the same as without tracing.

#### Scenario: Edit with traceparent
- **WHEN** an organizer edits a published event with trace id `4bf92f3577b34da6a3ce929d0e0e4736` and the relay sends the row
- **THEN** the message has a `traceparent` with that trace id, flags `01` and a span id that is not the request's, and its key and value are the event id and the row's payload

#### Scenario: Caller did not sample
- **WHEN** the edit's `traceparent` has trace flags `00`
- **THEN** the message's `traceparent` has the same trace id and flags `00`

#### Scenario: Trace state
- **WHEN** the edit also carries `tracestate: vendor=value`
- **THEN** the message has `tracestate: vendor=value`

#### Scenario: Row without trace context
- **WHEN** the relay sends a row whose `trace_context` is `NULL`
- **THEN** the message has neither `traceparent` nor `tracestate`

#### Scenario: Sent after an outage
- **WHEN** an organizer edits a published event with trace id `4bf92f3577b34da6a3ce929d0e0e4736` while Kafka cannot be reached, and a later relay run sends the row after Kafka returns
- **THEN** the message's `traceparent` has trace id `4bf92f3577b34da6a3ce929d0e0e4736`
