# event-storage Specification

## Purpose

Define the guarantees the database gives for events and their zone prices, independent of the service code that checks them first: integer prices, one active row per zone, consistent lifecycle states, and a schema migration that keeps the merged migrations intact (ADR-001, ADR-002, ADR-004, ADR-005).

## Requirements

### Requirement: Target schema from one migration
The schema SHALL reach the target data model through one new migration applied after the merged ones, which SHALL stay unchanged. Rolling that migration back SHALL leave the initial tables, empty.

#### Scenario: Migrated database
- **WHEN** every migration is applied to an empty database
- **THEN** the tables `events`, `event_pricing_tiers`, `outbox` and `idempotency_keys` exist, and `partners`, `event_schedules`, `event_sales`, `event_media` and `event_seats` do not

#### Scenario: Rollback
- **WHEN** the target schema migration is rolled back
- **THEN** the initial tables exist again, empty, and applying the migration again succeeds

### Requirement: Prices are positive integers in US dollars
Zone prices SHALL be stored as integers in thousandths of a US dollar, either null or greater than `0`, with currency `USD`.

#### Scenario: Zero price rejected
- **WHEN** a zone row is stored with `price` `0`
- **THEN** the database rejects it

#### Scenario: Other currency rejected
- **WHEN** a zone row is stored with currency `EUR`
- **THEN** the database rejects it

### Requirement: One active row per zone
An event SHALL have at most one zone row per `venue_zone_id` that is not soft-deleted. Soft-deleted rows SHALL NOT count, and a `venue_zone_id` SHALL match `^[A-Za-z0-9_-]{1,64}$`.

#### Scenario: Duplicate active zone
- **WHEN** a second active row with the same event and `venue_zone_id` is stored
- **THEN** the database rejects it

#### Scenario: Zone again after soft delete
- **WHEN** the existing row for a zone is soft-deleted and a new active row for the same zone is stored
- **THEN** the database accepts it

#### Scenario: Malformed zone id
- **WHEN** a zone row is stored with `venue_zone_id` `z pit`
- **THEN** the database rejects it

### Requirement: Lifecycle states stay consistent
The database SHALL reject an event that is `Scheduled` without `artist`, venue, map version, `event_starts_at` or a sales window, an event published while not `Scheduled`, a sales window whose start is not before its end or that ends after the show, doors that open after the show starts, and a venue without its map version.

#### Scenario: Incomplete scheduled event
- **WHEN** an event is stored as `Scheduled` without a sales window
- **THEN** the database rejects it

#### Scenario: Published draft
- **WHEN** a `Draft` event is stored with a `published_at`
- **THEN** the database rejects it

#### Scenario: Window after the show
- **WHEN** an event is stored with `sale_ends_at` later than `event_starts_at`
- **THEN** the database rejects it

#### Scenario: Venue without map version
- **WHEN** an event is stored with a `venue_id` and no `venue_map_version`
- **THEN** the database rejects it

### Requirement: Event defaults
A new event row SHALL default to `status` `Draft`, `version` `1`, an empty `support_acts` array and no `published_at`.

#### Scenario: Defaults applied
- **WHEN** an event is stored with only `id`, `organizer_id` and `name`
- **THEN** it has `status` `Draft`, `version` `1`, `support_acts` `{}` and `published_at` null

### Requirement: Outbox rows have a trace context column
A migration applied after the target schema migration SHALL add a nullable `trace_context text` column to `outbox`. Rolling it back SHALL drop the column and keep the rows.

#### Scenario: Trace context round trip
- **WHEN** the trace context migration is rolled back with an outbox row in the table, and applied again
- **THEN** the column is gone and the row remains after the rollback, and the column is back, `NULL` for that row, after the reapply
