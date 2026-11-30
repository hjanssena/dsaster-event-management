# event-data-model Specification

## Purpose

Define the target PostgreSQL schema, constraints, partial and unique indexes, SeaORM entity mappings, and soft-deleted zone exclusion rules for Event Service (`docs/architecture/data-model.md`, ADR-001, ADR-005).

## ADDED Requirements

### Requirement: Single migration replaces legacy schema with target tables
A single new migration SHALL drop the legacy tables (`event_seats`, `event_media`, `event_sales`, `event_schedules`, `event_pricing_tiers`, `events`, `partners`) and create `events`, `event_pricing_tiers`, `outbox`, and `idempotency_keys` with every column, check constraint, foreign key, and index defined in `docs/architecture/data-model.md`. Merged migrations SHALL NOT be modified.

#### Scenario: Legacy tables removed and target tables created
- **WHEN** all migrations run on a fresh database
- **THEN** `partners`, `event_schedules`, `event_sales`, `event_media`, and `event_seats` do not exist
- **AND** `events`, `event_pricing_tiers`, `outbox`, and `idempotency_keys` exist with all target columns and indexes

#### Scenario: Migration rollback and re-apply
- **WHEN** the target schema migration is rolled back and re-applied (or all migrations are rolled back and re-applied)
- **THEN** the rollback and subsequent re-apply complete without database errors

### Requirement: Events table enforces domain invariants via check constraints
The `events` table SHALL enforce venue pairing (`(venue_id IS NULL) = (venue_map_version IS NULL)`), doors ordering (`doors_open_at <= event_starts_at`), sales window pairing and ordering (`sale_starts_at < sale_ends_at <= event_starts_at`), scheduled completeness, publication only when scheduled, `support_acts` cardinality at most 20, `https://` poster URLs, non-blank trimmed text fields, valid statuses (`Draft` or `Scheduled`), and `version >= 1`.

#### Scenario: Invalid event invariants are rejected by PostgreSQL
- **WHEN** inserts violate `chk_events_venue_pair`, `chk_events_doors_order`, `chk_events_sales_window_pair`, `chk_events_sales_before_show`, `chk_events_scheduled_completeness`, `chk_events_published_only_when_scheduled`, blank `name`, more than 20 `support_acts`, non-https `poster_url`, invalid `status`, or `version < 1`
- **THEN** PostgreSQL rejects each statement with a check constraint violation

### Requirement: Zone pricing uses string venue zone IDs, integer USD thousandths, and soft delete
`event_pricing_tiers` SHALL store `venue_zone_id` matching `^[A-Za-z0-9_-]{1,64}$`, nullable `BIGINT` `price` (`price IS NULL OR price > 0`), `currency = 'USD'`, `deleted_at`, `ON DELETE CASCADE` to `events(id)`, and a partial unique index on `(event_id, venue_zone_id) WHERE deleted_at IS NULL`.

#### Scenario: Soft-deleted zone allows re-inserting an active zone with the same ID
- **WHEN** an event has a soft-deleted row (`deleted_at IS NOT NULL`) for `venue_zone_id = "z-pit"`
- **THEN** inserting an active row (`deleted_at IS NULL`) for `"z-pit"` succeeds
- **AND** inserting a second active row for `"z-pit"` on the same event fails the partial unique index

#### Scenario: Invalid zone ID, non-positive price, or non-USD currency is rejected
- **WHEN** an insert provides an invalid `venue_zone_id`, `price <= 0`, or `currency <> 'USD'`
- **THEN** PostgreSQL rejects the insert

### Requirement: Outbox and idempotency_keys enforce lifecycle integrity
`outbox` SHALL reference `events(id) ON DELETE RESTRICT`, restrict `type` to `EventPublished` or `EventUpdated`, and require `version >= 1`. `idempotency_keys` SHALL enforce composite primary key `(organizer_id, key)`.

#### Scenario: Outbox restricts deleting an event with outbox rows
- **WHEN** an `outbox` row references an event and a `DELETE FROM events` is attempted
- **THEN** PostgreSQL rejects the delete due to `ON DELETE RESTRICT`
