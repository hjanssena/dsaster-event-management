# Observability traces specification delta

## ADDED Requirements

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
