# Design: T-195 target data model and read endpoints

## Context

See proposal.md (Why). The current code that shapes the approach:

- **Repository and service.**
  - `EventRepository` (`src/repository/event_repo.rs`) has a SeaORM and a mock implementation.
  - `find_by_id` loads an aggregate from 4 child tables with one query each. `find_paginated` loads schedules per event.
  - `EventService` holds the repository, a `VenueClient` (used only by the legacy create and update) and `PaginationConfig`.
- **Handlers.** `src/api/event_api.rs` has `GET /`, `GET /:id`, the legacy `POST /` and `PATCH /:id`. The router mounts it under `/api/v1/events` and the `/events` alias.
- **Migrations.** `000001` creates the initial tables, `000002` seeds two partners, and `m20261129_000001` (T-194) dropped `fk_events_organizer_id`.
- **Tests.**
  - `tests/event_api_test.rs` and `tests/event_service_test.rs` run on `MockEventRepository`. Most of them cover the legacy `POST`/`PATCH`.
  - `tests/auth_test.rs` exercises authentication through `POST`/`PATCH`.
  - The JSON-body `400` tests (http-errors) use `POST`.
- **Available pieces.** `MaybeAuthenticated` and `Identity::is_organizer` already exist (T-194). `TestDb` gives each test a migrated database.

## Goals / Non-Goals

**Goals**
- The schema matches the data model exactly, so #196–#198 add behavior without touching it.
- Every read follows the contract and ADR-007's visibility rules, with time checks on the database clock (ADR-002).
- The read paths are tested on real PostgreSQL. No mock repository is left (ADR-011).

**Non-Goals**
- Any write endpoint, the outbox writer, the idempotency store, or the publish job (#196, #198).
- Reading venues or zones from Venue Service (#197).
- Entities for `outbox` and `idempotency_keys`. They are added with the code that uses them.

## Decisions

### 1. One migration that drops and recreates

`m20261130_000001_target_event_schema`:

- **`up`:**
  - Runs `DROP TABLE IF EXISTS ... CASCADE` on the seven legacy tables, children first.
  - Then creates the four target tables with raw SQL (`execute_unprepared`). The checks, partial indexes, `text[]` default and regex check are clearer in SQL than in sea-query's builder, and the SQL can be compared line by line with the data model.
  - Constraint and index names are the ones in the data model.
- **`down`:**
  - Drops the four target tables.
  - Calls the `000001` migration's `up` to recreate the initial tables empty, then drops `fk_events_organizer_id`.
  - That restores the exact state after `m20261129_000001`, so rolling back further runs the earlier `down`s unchanged. `000002`'s `down` deletes its seed rows by id and works on empty tables.

*Alternative:* sea-query builders for every column. Rejected: about 300 lines for what is about 90 lines of SQL. Partial indexes and some checks would need `Expr::cust` anyway.

### 2. Entities

- **`event::Model`:**
  - Field types: `venue_id: Option<Uuid>`, `venue_map_version: Option<i32>`, `support_acts: Vec<String>` (needs the `postgres-array` feature on `sea-orm`), `status: EventStatus`, `version: i32`. All times are `Option<DateTimeUtc>`, except `created_at`/`updated_at`.
  - Relation: `has_many` to `event_pricing_tier`.
- **`EventStatus`:** a `DeriveActiveEnum` over the strings `Draft` and `Scheduled`. Its serde form is the same string. It also implements `ToSchema` and `Deserialize`, so `GET /mine?status=` rejects any other value with ADR-010's `400` through `ApiQuery`.
- **`event_pricing_tier::Model`:** `venue_zone_id: String`, `name`, `price: Option<i64>`, `currency`, `deleted_at: Option<DateTimeUtc>`, and the timestamps.

### 3. Repository: three queries per page, two per event

`EventRepository` keeps its trait, now with only the SeaORM implementation. Its methods:

- `find_by_id(id) -> Option<(event::Model, Vec<event_pricing_tier::Model>)>`. One query for the event and one for its active zones (`deleted_at IS NULL`), ordered by `venue_zone_id`. The data model gives zones no order, and this one is stable.
- `list_published(filter, page, per_page)`:
  - one `COUNT` query
  - one page query: `published_at IS NOT NULL AND event_starts_at > now()` plus the filters, `ORDER BY event_starts_at, id`, `LIMIT/OFFSET`
  - one `SELECT event_id, min(price) ... WHERE event_id IN (<page ids>) AND deleted_at IS NULL GROUP BY event_id` for `min_price`

  That is 3 statements for any page size, or 2 when the page is empty. `now()` is the database clock (ADR-002).
- `list_by_organizer(organizer_id, status, page, per_page)`: a `COUNT` and a page query, `ORDER BY updated_at DESC, id DESC`.

The repository returns models. The service maps them to DTOs, which keeps HTTP shapes out of the repository.

*Alternative:* a correlated subquery for `min_price` in the page query. It's equivalent, but it needs `Expr::cust` and a hand-mapped result struct. The separate grouped query stays in SeaORM's typed API.

### 4. Service and visibility

`EventService::new(repo, pagination)`. The `VenueClient` parameter is gone, because nothing reads venues until #197, and an unused field fails `cargo lint`.

- `get_event(id, caller: Option<&Identity>)` returns the event when `published_at` is set, or when `caller` is an organizer whose `id` equals `organizer_id`. Otherwise it returns `NotFound("Event with ID {id} not found")`, the same message as a missing id.
- `list_events(query)` and `list_my_events(identity, query)` clamp `page` and `per_page` as `get_events` does today. `list_my_events` returns `403` when `!identity.is_organizer()`.

### 5. DTOs and handlers

- **DTOs in `src/model/dtos.rs`:**
  - `EventDto` (the event object), with `ZoneDto` and `SalesWindowDto`.
  - `EventSummaryDto` (public item) and `MyEventSummaryDto` (organizer item).
  - `PaginatedResponseDto<T>` with the aliases `PaginatedEventSummaryResponse` and `PaginatedMyEventSummaryResponse`.
  - `PublicEventsQuery` (`page`, `per_page`, `venue_id`, `organizer_id`) and `MyEventsQuery` (`page`, `per_page`, `status`).
- **Field rules.** Fields are snake_case as in the contract. `currency` is always the constant `"USD"`. `sales_window` is `Some` only when both window times are set, which the database already guarantees as a pair.
- **Handlers:**
  - `GET /` uses `ApiQuery<PublicEventsQuery>`.
  - `GET /mine` uses `Authenticated` and `ApiQuery<MyEventsQuery>`. It is declared before `/:id`; matchit prefers static segments anyway.
  - `GET /:id` uses `ApiPath<Uuid>` and `MaybeAuthenticated`.
- **Removed routes.** `POST /` and `PATCH /:id` are removed, so Axum answers `405` for them.
- **Kept.** The `/events` alias keeps the same routes.

Removed DTOs: `CreateEventRequestDto`, `UpdateEventRequestDto`, `EventConfirmationDto`, `CreateEventDto`, `CreateEventPricingTierDto`, `UpdateEventStatusDto`, `EventUpdateChanges`, `EventScheduleDto`, `EventPricingTierDto`, `EventSaleDto`, `EventMediaDto`, `EventResponseDto`, `EventPaginationQueryDto`. `RequestTime` stays, because `parse_request_time` and its tests stay for #196.

### 6. Tests

- **`tests/common/fixtures.rs`:**
  - `EventFixture` is a builder with valid defaults for a draft, a scheduled event and a published upcoming event. It inserts through the SeaORM entity.
  - `zone(event_id, venue_zone_id, price)` inserts a zone, with an optional `deleted_at`.
  - Past and future times are relative to `Utc::now()`.
- **`tests/event_api_test.rs` (rewritten).** Router tests for every `event-reads` scenario, plus the kept public OpenAPI, Swagger and alias tests. Each test gets its own `TestDb` and builds the real router on it.
- **Statement count.** A clone of `db.conn` gets a SeaORM metric callback that increments an `AtomicUsize`. The test reads the public list with 1 and with 15 published events and compares the counts.
- **`tests/event_service_test.rs` (rewritten).** It keeps the `parse_request_time` tests and the page-size tests (default 7, max 50, page 0), now on the database.
- **`tests/auth_test.rs` (rewritten).** The same scenario list, using `GET /mine` and the owner read. The migration tests from T-194 move into the new storage tests, because the target migration drops `partners`.
- **`tests/storage_test.rs` (new).** One test per `event-storage` scenario, using raw SQL inserts that should succeed or fail, plus the rollback round trip.
- **`tests/foundation_test.rs`.** The ADR-010 body tests (invalid JSON, wrong type, missing field, missing `Content-Type`) go through a test-only `POST` route that takes `ApiJson<T>`, wrapped in the real middleware.

## Risks / Trade-offs

- [The service can't create events between this merge and #196] → No consumer depends on writes yet (the contract tells them to build against the target). Fixtures cover the tests, and #196 is next on the critical path.
- [The migration drops every event in every environment] → No environment has live data (data model, "Migration Delta"). If one gets data before this ships, that section has to be revisited first.
- [Zones ordered by `venue_zone_id` may not match the venue map's order] → The contract gives no order. #197 can add a position column if Product wants map order.
- [`OFFSET` paging gets slower on deep pages] → Page size is capped at `EVENTS_PAGE_SIZE_MAX`. Keyset paging can come later without changing the envelope.

## Migration Plan

Deploy normally: the migration runs at startup. Roll back by deploying the previous image after running the migration's `down`. The previous image expects the initial tables, which `down` recreates empty.
