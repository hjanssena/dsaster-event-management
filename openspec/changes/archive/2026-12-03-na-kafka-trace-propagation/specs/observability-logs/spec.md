# Observability logs specification delta

## ADDED Requirements

### Requirement: Every Kafka send is logged when started and when finished
The relay SHALL write, inside each row's producer span, `kafka send started` with `topic`, `key`, `outbox_id`, `type` and `version`, and then `kafka send finished` with the same fields, `outcome` and `duration_ms`.
- `outcome` is `acked` or `failed`.
- An `acked` line also has `partition` and `offset` and is at `INFO`.
- A `failed` line also has `error` and is at `WARN`.
- `started` is at `INFO`.

Neither line SHALL contain the payload.

#### Scenario: Edit then relay
- **WHEN** an organizer edits a published event with trace id `4bf92f3577b34da6a3ce929d0e0e4736` and the relay sends the row
- **THEN** there is one `kafka send started` and one `kafka send finished` line for the row, both with `trace_id` `4bf92f3577b34da6a3ce929d0e0e4736`, and the `finished` line is at `INFO` with `outcome` `acked`, a `partition` and an `offset`

#### Scenario: Unreachable broker
- **WHEN** the relay sends a row while Kafka cannot be reached
- **THEN** its `kafka send finished` line is at `WARN` with `outcome` `failed`, an `error` and no `offset`

#### Scenario: Payload never logged
- **WHEN** `LOG_LEVEL` is `trace` and the relay sends a row for an event named with a unique marker
- **THEN** no line contains that name
