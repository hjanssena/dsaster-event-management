# Design — T-195: Target Data Model and Read Endpoints

## 1. Migration Design (`m20261130_000001_target_event_schema`)

The existing merged migrations (`m20260101_000001`, `m20260101_000002`, `m20261129_000001`) remain unmodified. Migration #4 replaces the schema in one step:

1. **Drop legacy tables in dependency order:** `event_seats`, `event_media`, `event_sales`, `event_schedules`, `event_pricing_tiers`, `events`, `partners`.
2. **Create target tables with PostgreSQL DDL (`execute_unprepared` inside SeaORM migration):**
   - `events`: all columns, defaults, inline column checks, and named table checks (`chk_events_venue_pair`, `chk_events_doors_order`, `chk_events_sales_window_pair`, `chk_events_sales_before_show`, `chk_events_scheduled_completeness`, `chk_events_published_only_when_scheduled`) plus indexes (`idx_events_public_listing`, `idx_events_organizer`, `idx_events_venue`, `idx_events_pending_publish`).
   - `event_pricing_tiers`: `venue_zone_id VARCHAR(64)` with regex check `^[A-Za-z0-9_-]{1,64}$`, nullable `BIGINT price` (`price IS NULL OR price > 0`), `currency = 'USD'`, `deleted_at TIMESTAMPTZ`, `ON DELETE CASCADE` to `events(id)`, and partial unique index `uq_event_pricing_tiers_active_zone` on `(event_id, venue_zone_id) WHERE deleted_at IS NULL`.
   - `outbox`: `BIGSERIAL` PK, `event_id` referencing `events(id) ON DELETE RESTRICT`, `type IN ('EventPublished', 'EventUpdated')`, `version >= 1`, `payload JSONB`, `created_at`, `sent_at`, plus `idx_outbox_unsent` and `idx_outbox_event_id`.
   - `idempotency_keys`: composite PK `(organizer_id, key)`, `request_hash VARCHAR(64)`, nullable `response_status SMALLINT` and `response_body JSONB`, `created_at`, plus `idx_idempotency_keys_created_at`.
3. **Rollback (`down`):** drops the 4 target tables and recreates the 7 initial tables empty in the post-migration-3 state (without `fk_events_organizer_id`), enabling full `Migrator::down(&conn, None)` across all 4 migrations without errors.

## 2. SeaORM Entities & Integer Money

- `sea-orm` enables `postgres-array` so `event::Model.support_acts: Vec<String>` maps directly to PostgreSQL `TEXT[]`.
- `rust_decimal` and `with-rust_decimal` / `utoipa/decimal` are removed so monetary fields are exclusively `i64` (`BIGINT`, ADR-005).
- `outbox::Model` maps the SQL `type` column via `#[sea_orm(column_name = "type")] pub message_type: String`.
- `idempotency_key::Model` declares both `organizer_id` and `key` with `#[sea_orm(primary_key, auto_increment = false)]`.

## 3. Contract DTOs & Mapping

- `EventResponseDto` matches the 20 fields of the contract `event object`, preserving `null` for unset optional/draft fields (no `skip_serializing_if`) and always emitting `"currency": "USD"` and UTC RFC 3339 timestamps (`Z`).
- `PublicEventSummaryDto` carries `id`, `name`, `artist`, `event_starts_at`, `venue_id`, `poster_url`, `min_price: Option<i64>` (serializes as integer `30000` when active priced zones exist, safely avoiding `500` if a row has none), `currency: "USD"`, and `sales_window: SalesWindowDto`.
- `OrganizerEventSummaryDto` carries `id`, `version`, `status`, `name`, `artist`, `event_starts_at`, `venue_id`, `poster_url`, `sales_window: Option<SalesWindowDto>`, `published_at`, and `updated_at`.
- `PublicEventsQueryDto` accepts only `page`, `per_page`, `venue_id`, and `organizer_id`. Any extraneous parameter such as `status=Draft` is ignored and never broadens results beyond published upcoming events (ADR-007).
- `MyEventsQueryDto` accepts `page`, `per_page`, and optional `status`. `EventService::get_my_events` validates `status` against `Draft` and `Scheduled`, rejecting any other value with `AppError::BadRequest` (`400`).

## 4. N+1-Free Read Queries

- **`find_public_paginated`**:
  1. Filters `published_at IS NOT NULL`, `event_starts_at > now()` (database UTC clock), plus optional `venue_id` and `organizer_id`.
  2. Orders by `event_starts_at ASC, id ASC` (`idx_events_public_listing`).
  3. Runs `COUNT(*)` and fetches the page of `events`.
  4. If the page is non-empty, executes a single aggregated query across all returned event IDs:
     `SELECT event_id, MIN(price) FROM event_pricing_tiers WHERE event_id IN (...) AND deleted_at IS NULL AND price IS NOT NULL GROUP BY event_id`.
  - Query complexity is strictly $O(1)$ ($\le 3$ queries per request) regardless of `per_page`.
- **`find_by_organizer_paginated`**:
  1. Filters `organizer_id = caller.id` and optional `status`.
  2. Orders by `updated_at DESC, id DESC` (`idx_events_organizer`).
  3. Does not join or query `event_pricing_tiers` ($\le 2$ queries per request).
- **`find_by_id`**:
  1. Fetches the `events` row by primary key.
  2. Loads active zones with `WHERE event_id = $1 AND deleted_at IS NULL ORDER BY created_at ASC, venue_zone_id ASC`.

## 5. Visibility, Routing & Legacy Write Bridge

- **Visibility (`GET /api/v1/events/{id}`):** handler extracts `MaybeAuthenticated(caller)`. `EventService::get_event_by_id` returns the event if `published_at.is_some()`, or if `caller.is_some_and(|c| c.is_organizer() && c.id == event.organizer_id)`. Every other case returns `AppError::NotFound` with the same message as a missing event.
- **Compatibility alias (`/events`):** `event_api::routes()` mounts `/`, `/mine`, and `/:id` under `/api/v1/events`, while `event_api::legacy_alias_routes()` mounts only `/` and `/:id` under `/events`, honoring the contract rule that `/events` receives no new routes.
- **Removal of `MockEventRepository` & transitional writes:** `MockEventRepository` is deleted per ADR-011. Existing `POST /api/v1/events` and `PATCH /api/v1/events/{id}` stay operational on PostgreSQL by persisting directly onto the flattened `events` table (`status = 'Draft'`, `venue_map_version = Some(1)` paired with `venue_id`, `event_starts_at = Some(date)`, `version` incremented on update) until the upcoming C1 ticket rewrites them.
