# Design: T-196 event authoring

## Context

See proposal.md (Why). The code since #195 that shapes the approach:

- **Repository and service.** `EventRepository` (SeaORM only) has `find_by_id`, `list_published` and `list_by_organizer`. `EventService::new(repo, pagination)` decides visibility and pagination.
- **Entities and tables.** The `event` and `event_pricing_tier` entities exist. The `outbox` and `idempotency_keys` tables exist, but have no entities yet.
- **Configuration.** `AppConfig` already reads `publish_job.visibility_lead_days` (`u32`) and `idempotency.key_ttl` (`Duration`), but nothing uses them.
- **Existing pieces.**
  - `RequestTime` and `parse_request_time` (ADR-010).
  - `ApiJson`, which turns serde rejections into a JSON `400`.
  - `Authenticated`, which yields an `Identity`.
  - `AppError::Conflict` (`409`). A statement timeout already maps to `503`.
- **Tests.** `tests/common/fixtures.rs` writes events and zones directly. `common::state_with` builds the service.

## Goals / Non-Goals

**Goals**
- One write path for every edit (details, window, schedule). It takes the event's row lock, applies the sale lock by the database clock, increments `version`, publishes when the visibility moment is reached, and writes the outbox row, all in one transaction.
- `POST` follows the data model's idempotency lifecycle exactly: the key is inserted first, in the draft's transaction.
- Field rules and C4 checks are pure functions, unit-tested without a database.

**Non-Goals**
- `PUT /venue` and reading zones from Venue Service (#197). The C4 zone checks read whatever zones are stored.
- The publish job, the outbox relay, Kafka, and purging expired keys in bulk (#198). Expiry is still exact per key, at insert time.

## Decisions

### 1. Request DTOs and explicit null

- **`CreateEventRequest`:** `name: Option<String>` (a missing name is `422`, not a parse error), the optional show details, and `support_acts: Option<Vec<String>>`.
- **`PatchEventRequest`:** every field is a `Patch<T>`, an enum of `Absent`, `Null` and `Value(T)`. It is deserialized with `#[serde(default, deserialize_with = "patch")]`, the usual double-`Option` technique written locally (no `serde_with`).
- **`SalesWindowRequest`:** `starts_at` and `ends_at`, both `RequestTime` and required. A missing one is a serde error, so `ApiJson` answers `400`.
- **Unknown fields.** All three use `#[serde(deny_unknown_fields)]`. A server-owned field like `status`, or an unknown one like `date`, becomes serde's "unknown field" error, which `ApiJson` turns into `400` naming the field. One mechanism covers both, and the error says what was wrong.

### 2. Rules in `src/service/event_rules.rs`

- **`ShowDetails`.** `validate_create(req) -> Result<ShowDetails, AppError>` and `validate_patch(req, current: &event::Model) -> Result<DetailsChange, AppError>` trim text and check the contract's limits, returning `422` with the field name. Lengths count `chars()`, which are Unicode code points, matching Postgres's `char_length`. They parse times with `parse_request_time` and check the merged `doors_open_at <= event_starts_at` and `event_starts_at >= sale_ends_at`. On a `Scheduled` event, clearing `artist` or `event_starts_at` gets `422`.
- **Poster URL.** It must parse with `reqwest::Url`, have scheme `https` and a host, and be at most 2,048 characters.
- **Empty `PATCH`.** All fields `Absent` gets `400 "No fields to update"`. It is a client mistake rather than a rule violation, and it never increments `version`.
- **`validate_sales_window(req, current, now) -> Result<(DateTime, DateTime), AppError>`** enforces `now < starts < ends <= event_starts_at` by the server clock (C3). A draft without `event_starts_at` gets `422 "Set event_starts_at before the sales window"`, because the order can't be checked without it.
- **`check_schedulable(event, zones: ZoneSummary, now) -> Result<(), AppError>`** runs the C4 checks in the spec's order and returns the first failure. Fixed messages:
  - "artist is required to schedule"
  - "event_starts_at is required to schedule"
  - "a venue is required to schedule"
  - "the venue has no zones to price"
  - "every zone needs a price"
  - "a sales window is required to schedule"
  - "the sales window has already opened"

### 3. One transactional edit path in the repository

`EventRepository::update_event(id, organizer_id, lead_days, decide: Decide) -> Result<EditOutcome, AppError>`, where `Decide = Box<dyn FnOnce(&event::Model, ZoneSummary) -> Result<Decision, AppError> + Send>`. The closure keeps the rules in the service while the repository owns the transaction. A boxed closure keeps the trait object-safe.

In one transaction:
1. `SELECT *, (status = 'Draft' OR sale_starts_at > now()) AS editable FROM events WHERE id = $1 AND organizer_id = $2 FOR UPDATE`.
   - No row: `NotFound`. That covers both a missing id and another organizer's event, which get the same `404`.
   - `editable = false`: `Locked` (`409`). The lock is checked before validation, so a locked event is `409` whatever the body says (C5).
2. Count the active zones and the unpriced active zones (`ZoneSummary`). Only scheduling reads it.
3. Call `decide`:
   - `Err` rolls back, as a `422` or `400`.
   - `Decision::Unchanged` (scheduling an event that is already `Scheduled`) returns the event as it is.
   - `Decision::Apply(EventUpdate)` continues.
4. `UPDATE events SET <changed columns>, version = version + 1, updated_at = now() WHERE id = $1 AND (status = 'Draft' OR sale_starts_at > now()) RETURNING *`. The row lock from step 1 means only the time condition can fail here. Zero rows is `Locked`, which is how an edit that races the opening becomes `409` by the database clock.
5. **Publish (ADR-003).** If the returned row is `Scheduled` with `published_at IS NULL`, run `UPDATE events SET published_at = now() WHERE id = $1 AND status = 'Scheduled' AND published_at IS NULL AND sale_starts_at <= now() + make_interval(hours => 24 * $lead_days) RETURNING *`. It does not increment `version` a second time.
6. **Outbox (ADR-004).**
   - The publish in step 5 matched: insert `EventPublished` built from its row.
   - The row returned in step 4 already had `published_at`: insert `EventUpdated`.
   - Otherwise: nothing.
7. Commit and return the event with its active zones.

`EventUpdate` is a plain struct of optional column changes (`Option<Option<T>>` for nullable columns), applied to an `ActiveModel`. Scheduling sets `status = Scheduled`; its `WHERE` also requires `status = 'Draft'`, per the data model. A `Draft` with `editable = true` always matches, because of the row lock.

### 4. Outbox entity and payload

- **`model::outbox`.** The entity for the table. `payload` is a `serde_json::Value`.
- **The envelope**, built by `OutboxMessage::new(kind, event_dto, occurred_at)` and serialized to JSON:
  - `type`, `event_id`, `version`, `occurred_at`
  - `event`: the same `EventDto` that `GET /{id}` returns, built from the row and its active zones read in the same transaction
- **`occurred_at`** is the row's `published_at` for `EventPublished`, and its `updated_at` for `EventUpdated`. Both are the transaction's `now()`, which is the commit moment the contract describes.

### 5. Idempotent create

`IdempotencyKey(Uuid)` is a `FromRequestParts` extractor in `src/api/extract.rs`. A missing or non-UUID header gets `400`.

`EventRepository::create_draft(organizer_id, key, request_hash, new: NewEvent, ttl_hours) -> Result<CreateOutcome, AppError>` follows the data model's lifecycle:

1. In a transaction, run `DELETE FROM idempotency_keys WHERE organizer_id = $1 AND key = $2 AND created_at < now() - make_interval(hours => $3)`.
2. Run `INSERT ... (organizer_id, key, request_hash) ON CONFLICT DO NOTHING RETURNING key`. Postgres makes this wait on an uncommitted row with the same key, bounded by `statement_timeout`, which already maps to `503`.
3. **Inserted:** insert the event, build `EventDto`, set `response_status = 201` and `response_body` on the key row, commit, and return `Created(dto)`.
4. **Not inserted:** roll back and read the committed row.
   - Its `request_hash` differs: `Mismatch` (`422`).
   - It matches: `Replayed(status, body)`.
   - It vanished, because the first request rolled back between the conflict and the read: retry once from step 1.

**Request hash.** The SHA-256 hex digest (with `sha2`) of `serde_json::to_vec` of the validated `ShowDetails`. That's the request as parsed and normalized, so field order, whitespace and trimming don't change it, as the data model specifies.

**Validation first.** The body is validated before the key flow starts, so a rejected create stores no key and a corrected retry works.

### 6. Service wiring and handlers

- **`EventService::new`** gains `visibility_lead_days: u32` and `idempotency_key_ttl: Duration`. `main.rs` passes `config.publish_job.visibility_lead_days` and `config.idempotency.key_ttl`, and `common::state_with` passes the defaults (10 days, 24 hours).
- **Service methods.** `create_event`, `patch_event`, `set_sales_window` and `schedule_event` check `identity.is_organizer()` first (`403`). They then call the repository and map `EditOutcome` to `200`, `404` or `409`.
- **Handlers:**
  - `POST /` returns `(StatusCode, Json<Value>)`, so a replay can return its stored status and body.
  - `PATCH /:id`, `PUT /:id/sales-window` and `POST /:id/schedule` return `Json<EventDto>`.
- **Documentation.** utoipa annotations list every status code, and `ApiDoc` registers the request schemas.

### 7. Tests

- **`tests/authoring_test.rs`.** Router tests on `TestDb` for each `event-authoring` scenario.
  - Venue and zones come from fixtures, since nothing sets them through the API until #197.
  - Lock race: the test writes `sale_starts_at = now() + interval '1 second'` with SQL, waits 1.2 s and patches. The request has no application-level time check, so only the database clock can produce the `409`.
- **`tests/idempotency_test.rs`.** The concurrency test sends 5 requests through a `tokio::task::JoinSet`. Expiry is tested by backdating `created_at` with SQL.
- **`tests/publication_test.rs`.** It reads `outbox` rows with SQL and compares each payload's `event` with `GET /{id}`.
- **Unit tests** in `event_rules.rs` and `dtos.rs` (`Patch` deserialization) cover the rules without a database.

## Risks / Trade-offs

- [The row lock in step 1 serializes concurrent edits of one event] → An edit is a few statements, and serializing them is what keeps outbox rows in version order (ADR-004).
- [The C4 window check uses the server clock while the lock uses the database clock] → This follows C3 and C4 ("server time") and C5 ("database clock"). A skew of seconds only matters at the very moment sales open, where the lock still decides.
- [Scheduling can't be done through the API until #197 sets venues] → Fixtures cover the tests. The deployed service can create and edit drafts and set windows meanwhile.
- [`deny_unknown_fields` rejects fields that future clients might send] → That's intended: a silently dropped field hides client bugs (ADR-007).

## Migration Plan

No schema change: the tables exist since #195. Deploy normally. Rolling back to the #195 image removes the write endpoints again. The data it wrote stays valid for that image.
