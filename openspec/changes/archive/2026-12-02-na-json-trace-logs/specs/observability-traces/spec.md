# Observability traces specification delta

## Purpose

Define the trace context of the work Event Service does, so its logs and spans join the trace Traefik starts for each request (W3C Trace Context, epic #56, ADR-012).

## ADDED Requirements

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
