# T-195: Migrate to the target data model and serve the read endpoints

## Why

The initial database schema (`partners`, `event_schedules`, `event_sales`, `event_media`, `event_seats`, and decimal `event_pricing_tiers`) does not match the reconciled target data model (`docs/architecture/data-model.md`) or service contract (`docs/event-propagation/contract-event-service.md`). In particular:

- Public list reads currently expose unpublished drafts and past events, accept a `status` filter, return decimal string prices with arbitrary currencies, and execute N+1 child queries per event.
- Single-event reads expose unpublished events to anonymous callers and non-owners, violating ADR-007.
- Organizers have no endpoint to list their own events across draft and scheduled states (`GET /api/v1/events/mine`).
- Legacy in-memory `MockEventRepository` tests verify mock logic rather than real PostgreSQL constraints and SQL queries (ADR-011).

Because no environment holds live data yet, replacing the schema in one migration and rebuilding the entities, repository, DTOs, and read endpoints now establishes the target foundation for upcoming C1–C6 write and propagation work.

## What Changes

- **Target schema migration (`docs/architecture/data-model.md`):** add one new reversible migration (`src/migration/m20261130_000001_target_event_schema.rs`) that drops the legacy tables (`event_seats`, `event_media`, `event_sales`, `event_schedules`, `event_pricing_tiers`, `events`, `partners`) and creates `events` (with `support_acts TEXT[]` and `venue_map_version INTEGER`), `event_pricing_tiers` (with string `venue_zone_id VARCHAR(64)`, nullable `BIGINT` price in USD thousandths, and soft-delete `deleted_at`), `outbox`, and `idempotency_keys`, with every constraint and index specified in the data model. All merged migrations remain untouched.
- **Entities and dependencies:** rebuild `event` and `event_pricing_tier`, add `outbox` and `idempotency_key`, and delete legacy `event_media`, `event_sale`, `event_schedule`, and `event_seat`. Enable SeaORM's `postgres-array` feature for `support_acts TEXT[]` (no new external crate) and remove `rust_decimal` (ADR-005).
- **Contract DTOs:** rebuild `EventResponseDto` around the contract `event object` (integer USD thousandths, UTC timestamps, `zones` with string `venue_zone_id`, `venue_map_version`, `sales_window`, `version`, `published_at`), and introduce `PublicEventSummaryDto`, `PublicEventsQueryDto`, `OrganizerEventSummaryDto`, and `MyEventsQueryDto`.
- **Read endpoints:**
  - `GET /api/v1/events`: public, returns only published events whose show has not started (`published_at IS NOT NULL` and `event_starts_at > now()`), ordered soonest first (`event_starts_at ASC, id ASC`), filtering by `venue_id` and `organizer_id` with no `status` filter. Items include `min_price` (computed over active `deleted_at IS NULL` zones via one batched query, zero N+1) and `"currency": "USD"`.
  - `GET /api/v1/events/{id}`: uses `MaybeAuthenticated`; returns a published event to anyone and an unpublished event only to its owning `ORGANIZER` token, answering `404` to everyone else.
  - `GET /api/v1/events/mine`: protected by `Authenticated` (`ORGANIZER` role required); returns the caller's events in any state ordered most recently updated first (`updated_at DESC, id DESC`), with an optional `status` filter (`Draft` or `Scheduled`; any other value gets `400`). Not mounted on the `/events` compatibility alias.
- **Database test harness and mock removal (ADR-011):** remove `MockEventRepository`, move read, auth, and transitional write tests onto `TestDb` (`TEST_DATABASE_URL`), and adapt existing `POST` and `PATCH` persistence to the flattened `events` table until C1 replaces them.
- **OpenAPI contract:** update `utoipa` annotations and `ApiDoc`, then regenerate `openapi.yml`.

## Capabilities

### New Capabilities

- `event-data-model`: Target PostgreSQL schema, constraints, partial/unique indexes, SeaORM entities, and soft-deleted zone exclusion.
- `event-reads`: Public upcoming listing (`GET /api/v1/events`), visibility-aware single-event read (`GET /api/v1/events/{id}`), organizer listing (`GET /api/v1/events/mine`), and N+1-free query execution.

### Modified Capabilities

- `authentication`: Extends public/owner read visibility and organizer-protected `/mine` authentication coverage on the real database harness.

## Impact

- **Code:**
  - New: `src/migration/m20261130_000001_target_event_schema.rs`, `src/model/outbox.rs`, `src/model/idempotency_key.rs`, `tests/common/fixtures.rs`, `tests/migration_test.rs`.
  - Changed: `Cargo.toml`, `src/migration/mod.rs`, `src/model/mod.rs`, `src/model/event.rs`, `src/model/event_pricing_tier.rs`, `src/model/dtos.rs`, `src/repository/event_repo.rs`, `src/repository/mod.rs`, `src/service/event_srv.rs`, `src/api/event_api.rs`, `src/api/mod.rs`, `src/openapi.rs`, `openapi.yml`, `AGENTS.md`, `tests/common/mod.rs`, `tests/auth_test.rs`, `tests/event_api_test.rs`, `tests/event_service_test.rs`.
  - Removed: `src/model/event_media.rs`, `src/model/event_sale.rs`, `src/model/event_schedule.rs`, `src/model/event_seat.rs`, and `MockEventRepository`.
- **Dependencies:** No new crates. Enables SeaORM's built-in `postgres-array` feature and removes `rust_decimal` and `utoipa`'s `decimal` feature.
- **Breaking changes (current API):** Replaces legacy nested `schedules`/`pricing_tiers`/`sales`/`media` response shapes and decimal prices with the target contract `event object` and integer USD thousandths; removes `status` and `id` query filters from `GET /api/v1/events`; restricts unpublished reads on `GET /api/v1/events/{id}` to the owning organizer.
