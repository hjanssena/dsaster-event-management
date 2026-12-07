# Event storage specification delta

## ADDED Requirements

### Requirement: Outbox rows have a trace context column
A migration applied after the target schema migration SHALL add a nullable `trace_context text` column to `outbox`. Rolling it back SHALL drop the column and keep the rows.

#### Scenario: Trace context round trip
- **WHEN** the trace context migration is rolled back with an outbox row in the table, and applied again
- **THEN** the column is gone and the row remains after the rollback, and the column is back, `NULL` for that row, after the reapply
