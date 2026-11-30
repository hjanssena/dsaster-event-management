# T-195: Migrate to the target data model and serve the read endpoints

## Why

The database still has the initial schema: schedules, sales, media and seats in their own tables, decimal prices, a `partners` table, and no `version`, `published_at`, sales window or outbox. Every later ticket depends on the target [data model](../../../docs/architecture/data-model.md): authoring (#196), venue zones (#197) and propagation (#198). The current reads also break the contract and ADR-007. The public list returns drafts and filters by any `status`, and `GET /{id}` shows any event to anyone. No environment holds live data (confirmed 2026-11-27), so the schema can be replaced in one migration.

## What Changes

- **Schema:** one new migration, `m20261130_000001_target_event_schema`.
  - It drops `event_seats`, `event_media`, `event_sales`, `event_schedules`, `event_pricing_tiers`, `events` and `partners`.
  - It creates `events`, `event_pricing_tiers`, `outbox` and `idempotency_keys` with every column, check constraint and index in the data model.
  - `down` recreates the initial tables empty.
  - The merged migrations are not edited.
- **Entities:**
  - `event` is rebuilt for the target columns, with `support_acts` as a Postgres `text[]` through SeaORM's `postgres-array` feature.
  - `event_pricing_tier` is rebuilt with a string `venue_zone_id`, a nullable `bigint` price and `deleted_at`.
  - `event_schedule`, `event_sale`, `event_media` and `event_seat` are deleted.
  - The `outbox` and `idempotency_keys` tables are created, but their entities come with #198 and #196, which use them.
- **Read endpoints, following the contract:**
  - `GET /api/v1/events` lists published events whose show hasn't started (database clock), soonest first.
    - Filters: `venue_id` and `organizer_id`. A `status` parameter has no effect.
    - Each item carries `min_price` and `currency: "USD"`.
  - `GET /api/v1/events/{id}` returns the full event object to anyone when the event is published. An unpublished event goes only to its owner's `ORGANIZER` token; everyone else gets `404`.
  - **New:** `GET /api/v1/events/mine` lists the caller's events in any state, most recently updated first, with an optional `status` filter. An unknown status gets `400`. It requires an organizer token.
- **DTOs:**
  - The event object with `zones`, `venue_map_version`, `sales_window`, `version` and `published_at`.
  - The public summary and the organizer summary.
  - Prices are integer thousandths of a dollar (ADR-005), and times are UTC.
- **BREAKING (current API):**
  - The legacy `POST /api/v1/events` and `PATCH /api/v1/events/{id}` are removed. They write tables this migration drops, and #196 rebuilds both to the contract. Until then the service only reads.
  - The response shapes change from `schedules`, `sales`, `media`, `pricing_tiers` and decimal prices to the contract's event object.
- **Removed code:** the legacy service and repository write paths, `MockEventRepository` and the legacy DTOs.
  - `EventService` no longer takes a `VenueClient`, because nothing reads venues until #197.
  - `HttpVenueClient`, `MockVenueClient` and their tests stay.
- **Tests:**
  - The read paths' tests run on the database harness (ADR-011), with events inserted as fixtures.
  - The authentication tests move from the removed `POST`/`PATCH` to `GET /mine` and the owner read.
  - The JSON-body `400` tests of the http-errors spec move to a test-only route, since no endpoint takes a JSON body until #196.

## Capabilities

### New Capabilities

- `event-reads`: the public event list, the event by id with owner-only visibility of unpublished events, the organizer's own list, and the response shapes they return.
- `event-storage`: the database guarantees behind events and zone prices. It covers integer prices, one active row per zone, the lifecycle checks that reject an incomplete `Scheduled` event, and a schema migration that keeps the merged migrations intact.

### Modified Capabilities

- `authentication`: scenarios that use the removed `POST`/`PATCH` move to `GET /api/v1/events/mine` and to the owner read of `GET /api/v1/events/{id}`. The requirements themselves are unchanged. #196 adds the authoring scenarios back.
- `event-update`: every requirement is removed, because the legacy `PATCH` and its schedule targeting are gone. #196 specifies the contract's `PATCH` under a new capability.

## Impact

- **Code:**
  - Changed: `src/model/event.rs`, `src/model/event_pricing_tier.rs`, `src/model/dtos.rs`, `src/model/mod.rs`, `src/repository/event_repo.rs`, `src/repository/mod.rs`, `src/service/event_srv.rs`, `src/api/event_api.rs`, `src/openapi.rs`, `src/main.rs`, `src/migration/mod.rs`, `Cargo.toml` (`postgres-array` feature; `rust_decimal` and its features removed, since prices are integers), `openapi.yml`.
  - Removed: `src/model/event_schedule.rs`, `src/model/event_sale.rs`, `src/model/event_media.rs`, `src/model/event_seat.rs`.
  - New: `src/migration/m20261130_000001_target_event_schema.rs`, `tests/common/fixtures.rs`.
  - Rewritten: `tests/event_api_test.rs`, `tests/event_service_test.rs`, `tests/auth_test.rs`. Changed: `tests/foundation_test.rs` (the JSON-body `400` tests).
- **API:** the event schemas change. `POST` and `PATCH` are removed, and `GET /mine` is added.
- **Crates:** none new. The `postgres-array` feature of `sea-orm` maps `text[]` to `Vec<String>`. It belongs to a crate we already use.
- **Docs:**
  - AGENTS.md: layout, testing section, and the status of `MOCK_VENUE_SERVICE`, `VENUE_SERVICE_*` and the `EVENTS_PAGE_SIZE_*` variables.
  - The Swagger description in `src/openapi.rs`.
  - The data model and the contract already describe the target, so they don't change.
- **Deployment:** the migration runs at startup and drops every event, which is acceptable because no environment holds live data. The deployed service can't create or edit events until #196.
