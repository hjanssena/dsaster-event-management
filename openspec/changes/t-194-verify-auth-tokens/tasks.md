# Tasks

Each task is one commit, in the message given. Each task's tests must pass before its commit. The OpenSpec change folder is committed with task 1.1. Database tests need `event-db` running and `TEST_DATABASE_URL` set (ADR-011).

## 1. Configuration

- [x] 1.1 Add `AuthConfig { jwt_secret: JwtSecret }` to `AppConfig`, read with `required_string("JWT_SECRET")`, plus `config::jwt_secret_from_env()` (design §6). `JwtSecret`'s `Debug` prints `[redacted]`. Keep `mock_auth` for now, because `main.rs` still uses it until 3.1.
  - Update the existing config tests to pass `JWT_SECRET`.
  - In `AGENTS.md`, mark `JWT_SECRET` "Read, not used yet". In `.env.example`, move `JWT_SECRET` out of the "upcoming" section.
  - Verify with unit tests for the "JWT secret required at startup" scenarios:
    - missing → the error names `JWT_SECRET`
    - whitespace only → the error names `JWT_SECRET`
    - missing together with `DATABASE_URL` → the error names both
    - `format!("{config:?}")` doesn't contain the secret
    - `jwt_secret_from_env`'s lookup form returns an error naming `JWT_SECRET` when it is unset
  - Commit `feat(T-194): require JWT_SECRET at startup`.

## 2. Token verification

- [x] 2.1 Add `jsonwebtoken` 9.x to `Cargo.toml` (the proposal states why). In `src/service/token_verifier.rs`, add `Identity` (`id`, `role`, `is_organizer()`), make `TokenVerifier::verify` synchronous and return `Identity`, and add `Hs256TokenVerifier` and `sign_token` (design §1, §2, §7). Adapt `MockTokenVerifier` to the new signature so the crate still builds. It is deleted in 3.1.
  - Verify with unit tests in `token_verifier.rs`:
    - a token from `sign_token` verifies to its `sub` and `role`
    - expired, wrong secret, `HS512`, `alg: none`, no `exp`, no `role`, non-UUID `sub`, `not-a-jwt` and `mock:<uuid>` each give `AppError::Unauthorized` with the same message
    - `is_organizer()` is true for `ORGANIZER` and `organizer`, and false for `VENUE_OWNER` and `FAN`
  - Commit `feat(T-194): verify HS256 Auth Service tokens`.

## 3. Organizer authentication end to end

- [ ] 3.1 Switch the service to the verifier (design §3, §4):
  - Replace `AuthenticatedPartner` with `Authenticated(Identity)` and add `MaybeAuthenticated(Option<Identity>)`.
  - `AppState` gets `token_verifier`. `EventService::create_event`/`update_event` take `&Identity`, and a non-owner gets the same `404` as a missing event.
  - Delete `AuthService`, `MockTokenVerifier`, `PartnerRepository` (both implementations), `DEV_*` constants, `model/partner.rs` and the `Partner` relation on `event`.
  - Remove `mock_auth` from `AppConfig` and the `MOCK_AUTH` line from `.env.example`. Wire `Hs256TokenVerifier::new(&config.auth.jwt_secret)` in `main.rs`.
  - Add `tests/common/auth.rs` (design §8). Move `tests/event_api_test.rs` and `tests/event_service_test.rs` to real tokens and `Identity`, and change the non-owner test from `403` to `404`.
  - Update the utoipa `401`/`403`/`404` descriptions on `POST` and `PATCH`, and regenerate `openapi.yml` with `cargo run --bin generate_openapi`.
  - Update the `AGENTS.md` Auth, dependencies and Testing bullets and the variable table (`MOCK_AUTH` row removed, `JWT_SECRET` Implemented).
  - Verify with `tests/auth_test.rs`, one test per scenario:
    - "Organizer endpoints require a verified HS256 token": valid token creates the event, plus each `401` case on `POST` and `PATCH` with a JSON `error` body
    - "No mock tokens in any environment": a `mock:` token gets `401`, and `AppConfig` built with `MOCK_AUTH=true` changes nothing
    - "Tokens are verified locally": a random `sub` is accepted with no Auth Service configured
    - "Identity comes only from the token": the stored `organizer_id` equals `sub`
    - "Organizer role required": `VENUE_OWNER` gets `403` on `POST` and `PATCH` with the event unchanged, and `organizer` is accepted
    - "Another organizer's event is not found": `404`, event unchanged
    - "Public endpoints treat bad tokens as anonymous": `GET /api/v1/events` and `GET /api/v1/events/{id}` with expired, wrong-secret and `not-a-jwt` tokens give the same status and body as without a token. A test-only route using `MaybeAuthenticated` returns `Some` for a valid token and `None` for missing or invalid ones.
  - Check that `git diff openapi.yml` changes only response descriptions.
  - Commit `feat(T-194): authenticate organizers with Auth Service tokens`.

## 4. Schema

- [ ] 4.1 Add `src/migration/m20261129_000001_drop_events_organizer_fk.rs`, register it in `src/migration/mod.rs`, and leave migrations `000001`/`000002` untouched (design §5).
  - Verify with a database test in `tests/auth_test.rs` on `TestDb`: insert an `events` row whose `organizer_id` is not in `partners` and confirm it succeeds; `fk_events_organizer_id` is absent from `pg_constraint`.
  - Verify the migration's `down` restores the constraint on an empty database.
  - Commit `feat(T-194): drop the events organizer foreign key`.

## 5. Developer token

- [ ] 5.1 Add `src/bin/dev_token.rs` with `--sub`, `--role` and `--expires-in-seconds` (design §7). Replace the mock-token section of the Swagger description in `src/openapi.rs` with how to get a token from `dev_token` or Auth Service, and regenerate `openapi.yml`. Update the README environment section (no `MOCK_AUTH`, how to run `dev_token`).
  - Verify with unit tests for "Developer token tool":
    - the default arguments produce a token that `Hs256TokenVerifier` with the same secret accepts as an organizer with `sub` `11111111-…`
    - `--role VENUE_OWNER` produces a token whose `Identity` is not an organizer
    - a bad `--sub` is an argument error
  - Run `cargo run --bin dev_token` with the `.env.example` secret and send the printed token to a locally running service: `POST /api/v1/events` succeeds.
  - Commit `feat(T-194): add a developer token command`.

## 6. Integration checks

- [ ] 6.1 Run `cargo fmt --all -- --check`, `cargo lint` and `cargo test` with `event-db` running and `TEST_DATABASE_URL` set. Run `openspec validate t-194-verify-auth-tokens --strict`. Then confirm:
  - `openapi.yml` matches the `cargo run --bin generate_openapi` output with no diff
  - `grep -rn "mock:\|MOCK_AUTH\|MockTokenVerifier\|PartnerRepository" src tests` finds nothing
  - only the files listed in proposal.md (Impact) changed
  - Record the results in `validation.md` in this change folder and mark the tasks done.
  - Commit `chore(T-194): record authentication validation`.
