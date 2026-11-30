# T-196: Build event authoring: drafts, edits, sales window, scheduling and the sale lock

## Why

Since #195 the service only reads: the legacy `POST` and `PATCH` were removed with the schema they wrote to. Organizers need the contract's authoring flow to build an event step by step and schedule it (C1, C3, C4). Edits must lock once sales open (C5, ADR-002), and every change must be versioned and recorded in the outbox when the event is public (ADR-003, ADR-004). #198 (Kafka relay and publish job) and #197 (venue zones) build on these write paths.

## What Changes

- **`POST /api/v1/events` (C1):**
  - Creates a `Draft` at `version: 1` for the caller. Only `name` is required; any show detail may be sent too.
  - Requires an `Idempotency-Key` UUID header (ADR-008); a missing or malformed key gets `400`.
  - A repeat with the same key and body returns the first `201` response. The same key with a different body gets `422`. A repeat that overlaps the first request waits for it, then returns its response.
- **`PATCH /api/v1/events/{id}` (C1):**
  - Edits `name`, `artist`, `tour`, `support_acts`, `event_starts_at`, `doors_open_at`, `description` and `poster_url`. Omitted fields stay as they are, and `null` clears an optional field.
  - These get `422`: a field outside the contract's limits, a time without an offset, `doors_open_at` after `event_starts_at`, `event_starts_at` before the end of the sales window, and clearing `artist` or `event_starts_at` on a `Scheduled` event.
  - An empty body gets `400`.
- **`PUT /api/v1/events/{id}/sales-window` (C3):** sets `starts_at` and `ends_at`. They must satisfy `now < starts_at < ends_at <= event_starts_at` by server time, or the request gets `422`.
- **`POST /api/v1/events/{id}/schedule` (C4):**
  - Moves a `Draft` to `Scheduled` only when every C4 check passes: artist, show start, a venue with at least one active zone and every active zone priced, and a sales window that hasn't opened. Otherwise it gets `422` naming the first failing check.
  - An event that is already `Scheduled` is returned unchanged with `200` until sales open.
- **Sale lock (C5, ADR-002):**
  - Every edit and scheduling is one conditional `UPDATE ... WHERE status = 'Draft' OR sale_starts_at > now()`, checked by the database clock. A `Scheduled` event whose sales have opened gets `409`, including an edit that races the opening.
  - Another organizer's event gets `404`, and a non-organizer gets `403`.
- **Versioning and outbox (ADR-003, ADR-004):**
  - Every accepted change increments `version` once, in the same `UPDATE`.
  - Editing a published event inserts a full-state `EventUpdated` outbox row in the same transaction.
  - When scheduling or an edit reaches the event's visibility moment (`sale_starts_at - EVENT_VISIBILITY_LEAD_DAYS`), the same transaction sets `published_at` and inserts `EventPublished`, without a second version increment.
  - Sending to Kafka is #198's job.
- **Server-owned fields:** `id`, `organizer_id`, `status`, `version`, `published_at`, `created_at` and `updated_at`, or any unknown field, in a request body get `400`.
- **Whitespace:** leading and trailing whitespace is trimmed before checking and saving.

## Capabilities

### New Capabilities

- `event-authoring`: create, edit, sales window, scheduling, the field rules, the sale lock and version increments of the organizer endpoints.
- `idempotent-create`: the `Idempotency-Key` contract of `POST /api/v1/events`: required key, replay, mismatch, overlapping repeats and expiry.
- `event-publication`: when a request publishes an event and which outbox rows an accepted change writes, with their payload. #198 extends it with the publish job and the relay.

### Modified Capabilities

- `authentication`: the requirements "Caller identity comes only from the token", "Organizer role required" and "Other organizers' events are hidden" get back their create and edit scenarios, using the new `POST` and `PATCH`.
- `event-reads`: "Event authoring endpoints absent" is removed, since `POST /api/v1/events` and `PATCH /api/v1/events/{id}` exist again.

## Impact

- **Code:**
  - Changed: `src/api/event_api.rs` (four new handlers and an `Idempotency-Key` extractor), `src/model/dtos.rs` (request DTOs, with explicit null handling for `PATCH`), `src/service/event_srv.rs` (validation, C4 checks, idempotency flow, publication), `src/repository/event_repo.rs` (transactional writes), `src/main.rs`, `src/openapi.rs`, `openapi.yml`, `AGENTS.md`.
  - New: `src/model/outbox.rs` and `src/model/idempotency_key.rs` (entities), `src/service/event_rules.rs` (field limits and C4 checks).
- **Tests:**
  - New: `tests/authoring_test.rs` (endpoints and the lock race), `tests/idempotency_test.rs`, `tests/publication_test.rs` (outbox rows).
  - Extended: `tests/auth_test.rs`. Changed: `tests/event_api_test.rs`, where the `405` test goes away.
- **Crates:** `sha2` 0.10 becomes a direct dependency. It computes the SHA-256 request hash that the data model specifies for `idempotency_keys.request_hash`. `sqlx-core` and `sqlx-postgres` already compile it, so no new crate enters the build. Poster URLs are checked with `reqwest::Url`, which is already a dependency.
- **Configuration:** `EVENT_VISIBILITY_LEAD_DAYS` and `IDEMPOTENCY_KEY_TTL_HOURS` move from "Read, not used yet" to "Implemented".
- **Deployment:** the service can create, edit and schedule events again. Scheduling needs a venue with priced zones, which only #197 can set through the API. Until then, only events whose venue was written directly to the database can be scheduled.
