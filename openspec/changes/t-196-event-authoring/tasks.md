# Tasks

Each task is one commit, in the message given. Each task's tests must pass before its commit. The change folder is committed with task 1.1. Database tests need `event-db` running and `TEST_DATABASE_URL` set (ADR-011).

## 1. Rules and request types

- [x] 1.1 Add the `outbox` and `idempotency_key` entities.
  - Add the request DTOs `CreateEventRequest`, `PatchEventRequest` (with the local `Patch<T>` deserializer) and `SalesWindowRequest`, all with `deny_unknown_fields` (design §1).
  - Add `src/service/event_rules.rs` with `validate_create`, `validate_patch`, `validate_sales_window` and `check_schedulable` (design §2).
  - Verify with unit tests:
    - `Patch`: absent, null and value; unknown and server-owned fields rejected
    - every "Field limits" scenario: trim, blank or long text, support acts, poster URL
    - "Show times": no offset, doors after the show, show before the end of sales
    - null `name` and an empty patch
    - clearing `artist` on a scheduled event
    - every sales-window order case, and no show start yet
    - every C4 check failing alone, with its message, and the pass case
  - Commit `feat(T-196): add authoring rules and request types`.

## 2. Create

- [x] 2.1 Add `sha2` 0.10 as a direct dependency.
  - Add the `IdempotencyKey` extractor, `EventRepository::create_draft` with the idempotency lifecycle (design §5), `EventService::create_event` and the `POST /` handler.
  - Wire `visibility_lead_days` and `idempotency_key_ttl` through `EventService::new`, `main.rs` and `common::state_with` (design §6).
  - Update utoipa and `ApiDoc`, and regenerate `openapi.yml`.
  - Remove `legacy_create_and_edit_are_405` from `tests/event_api_test.rs`. It covers the removed `event-reads` requirement.
  - Verify with database tests:
    - `tests/authoring_test.rs`: "Create a draft" (name only, show details, missing name) and the field rules through `POST`, including a server-owned field
    - `tests/idempotency_test.rs`: every `idempotent-create` scenario (missing and malformed key, same body, reformatted body, different body, two organizers, 5 concurrent creates, corrected retry, expired key)
    - `tests/auth_test.rs`: "Created event belongs to the token's subject" and `VENUE_OWNER` on `POST` gets `403`
  - Commit `feat(T-196): create drafts with an idempotency key`.

## 3. Edit path and sales window

- [x] 3.1 Add `EventRepository::update_event` with the row lock, the lock check, the conditional `UPDATE` and the version increment (design §3, steps 1–4 and 7).
  - Add `EventService::patch_event` and `set_sales_window`, and the `PATCH /:id` and `PUT /:id/sales-window` handlers.
  - Update utoipa and regenerate `openapi.yml`.
  - Verify with database tests in `tests/authoring_test.rs`:
    - "Partial edits"
    - "Scheduled events stay schedulable"
    - "Server-owned and unknown fields rejected"
    - "Sales window"
    - "Locked after sales open": edit and window after the opening, the race, a draft past its window
    - "Every change increments the version once"
    - "Unknown events"
    - "Show before the end of sales" through `PATCH`
  - In `tests/auth_test.rs`, cover `PATCH`/`PUT` with a `VENUE_OWNER` token (`403`) and on another organizer's event (`404`).
  - Commit `feat(T-196): edit show details and the sales window under the sale lock`.

## 4. Scheduling and publication

- [ ] 4.1 Add publication and outbox writes to the edit path (design §3 steps 5–6, design §4), `EventService::schedule_event` and the `POST /:id/schedule` handler.
  - Update utoipa and regenerate `openapi.yml`.
  - Verify with database tests:
    - `tests/authoring_test.rs`: "Schedule only when every check passes" (complete draft, each failing check, no zones), "Scheduling again is a no-op", and scheduling after sales opened gets `409`
    - `tests/publication_test.rs`: every `event-publication` scenario (no rows for drafts or early scheduling, scheduling inside the lead time, window moved inside the lead time, edit after publication, publication is final, payload equals `GET /{id}` with only active zones, locked edit writes nothing)
    - `tests/auth_test.rs`: schedule with a `VENUE_OWNER` token gets `403`, and on another organizer's event gets `404`
  - Commit `feat(T-196): schedule events and record publication in the outbox`.

## 5. Docs

- [ ] 5.1 Update the Swagger description in `src/openapi.rs` to walk through the authoring flow (create with `Idempotency-Key`, edit, sales window, schedule, the `409` lock) and regenerate `openapi.yml`.
  - Update AGENTS.md:
    - mark `EVENT_VISIBILITY_LEAD_DAYS` and `IDEMPOTENCY_KEY_TTL_HOURS` as Implemented
    - layout (`event_rules.rs`, the `outbox` and `idempotency_key` entities)
    - testing section (`authoring_test.rs`, `idempotency_test.rs`, `publication_test.rs`)
    - the "Every new behavior" note on writing events through fixtures until #197
  - Commit `docs(T-196): document event authoring`.

## 6. Integration checks

- [ ] 6.1 Run `cargo fmt --all -- --check`, `cargo lint` and `cargo test` with `event-db` running and `TEST_DATABASE_URL` set. Run `openspec validate t-196-event-authoring --strict`. Confirm that `openapi.yml` matches `cargo run --bin generate_openapi` with no diff, and that only the files listed in proposal.md (Impact) changed.
  - Start the service on an empty database. With a `dev_token` token, create a draft (and repeat it with the same key), patch it and set its window, and check the responses.
  - Record the results in `validation.md` and mark the tasks done.
  - Commit `chore(T-196): record authoring validation`.
