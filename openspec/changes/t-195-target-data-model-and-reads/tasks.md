# Tasks

Each task is one commit in the format `type(T-195): subject`. Database tests require `event-db` running and `TEST_DATABASE_URL` set (ADR-011).

## 1. Schema migration

- [ ] 1.1 Commit the OpenSpec change folder, enable `postgres-array` on `sea-orm` in `Cargo.toml`, add `src/migration/m20261130_000001_target_event_schema.rs`, and register it in `src/migration/mod.rs` without modifying any merged migration.
  - Add `tests/migration_test.rs` on `TestDb` verifying dropped legacy tables, created target tables/columns/indexes, every check constraint, foreign key actions (`CASCADE` on `event_pricing_tiers`, `RESTRICT` on `outbox`), partial unique active-zone index, and rollback/re-apply round-trips.
  - Update the two migration assertions at the bottom of `tests/auth_test.rs` for the new `events` schema and 2-step rollback back to `fk_events_organizer_id`.
  - Commit `feat(T-195): replace initial schema with target event data model`.

## 2. Entities, DTOs, and repository

- [ ] 2.1 Rebuild `src/model/event.rs` and `src/model/event_pricing_tier.rs`, add `src/model/outbox.rs` and `src/model/idempotency_key.rs`, delete legacy `event_media.rs`, `event_sale.rs`, `event_schedule.rs`, `event_seat.rs`, and remove `rust_decimal` / `utoipa/decimal` from `Cargo.toml`.
  - Rebuild `src/model/dtos.rs` around the contract `event object` (`EventResponseDto`, `EventZoneDto`, `SalesWindowDto`), `PublicEventSummaryDto`, `PublicEventsQueryDto`, `OrganizerEventSummaryDto`, and `MyEventsQueryDto`.
  - Rebuild `src/repository/event_repo.rs` and `src/repository/mod.rs`: remove `MockEventRepository` completely, implement `find_by_id` (active zones only), N+1-free batched `find_public_paginated`, `find_by_organizer_paginated`, and adapt transitional `create_event` / `update_event` to flattened `events`.
  - Commit `feat(T-195): rebuild entities repository and event DTOs`.

## 3. Read endpoints, OpenAPI, and database test suite

- [ ] 3.1 Update `src/service/event_srv.rs`, `src/api/event_api.rs`, and `src/api/mod.rs` to serve `GET /api/v1/events`, `GET /api/v1/events/{id}` (with `MaybeAuthenticated` and owner-only unpublished visibility), and `GET /api/v1/events/mine` (with `Authenticated`, `ORGANIZER` role, and strict `Draft`/`Scheduled` status validation; excluded from the `/events` legacy alias).
  - Update `utoipa` annotations and `src/openapi.rs`, and regenerate `openapi.yml` via `cargo run --bin generate_openapi`.
  - Add `tests/common/fixtures.rs` and move `tests/auth_test.rs`, `tests/event_service_test.rs`, and `tests/event_api_test.rs` onto `TestDb`, covering every scenario in `event-reads` and `authentication`, including an SQL query-count assertion proving zero N+1 queries on `GET /api/v1/events`.
  - Commit `feat(T-195): serve public and organizer event read endpoints`.

## 4. Docs and validation

- [ ] 4.1 Update `AGENTS.md` (`TEST_DATABASE_URL` implemented; remove obsolete `MockEventRepository` notes), run `cargo fmt --all -- --check`, `cargo lint`, `cargo test`, `cargo run --bin generate_openapi` (confirm zero diff), and `openspec validate t-195-target-data-model-and-reads --strict`. Record results in `validation.md` and mark all tasks complete.
  - Commit `chore(T-195): update docs and record validation`.
