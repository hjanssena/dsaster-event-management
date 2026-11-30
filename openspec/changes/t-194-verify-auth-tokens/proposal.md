# T-194: Verify Auth Service tokens and remove mock authentication

## Why

Event Service accepts `mock:<uuid>` tokens in every environment. A client can name any partner it wants to act as, and `MOCK_AUTH=false` still accepts the same format. The role is looked up in a local `partners` table that Auth Service has no way to fill, so every real organizer would get `401`. ADR-007 (amended 2026-11-16 and 2026-11-27) requires identity and role to come only from an `HS256` token verified locally with `JWT_SECRET`, with no mock tokens anywhere. Auth Service already issues that token (contract, [Auth Service](../../../docs/event-propagation/contract-event-service.md#auth-service)), and #195 needs it to serve owner-only reads.

## What Changes

- **Token verification (ADR-007):** an `HS256` verifier, configured from `JWT_SECRET`, replaces `MockTokenVerifier`. It accepts only `HS256` and requires a valid signature, an unexpired `exp`, a UUID `sub` and a string `role`. It checks no issuer, because the token has no `iss`. Verification never calls Auth Service.
- **Identity from the token only:** the caller is the token's `sub` and `role`. There is no partner lookup. `organizer_id` comes only from `sub`.
- **Role and ownership in the service:** organizer endpoints require `role` `ORGANIZER`, compared without case, or they get `403`. **BREAKING (current API):** on the current `PATCH /api/v1/events/{id}`, an organizer who doesn't own the event now gets `404` instead of `403` (ADR-007).
- **Public endpoints and anonymous callers:** public endpoints never answer `401` or `403`. An extractor for optional authentication treats a missing or invalid token as anonymous. #195 uses it for owner-only reads.
- **Configuration:** `JWT_SECRET` is required and must not be blank, and the service refuses to start without it. It is never logged. **BREAKING (deployment):** `MOCK_AUTH` is no longer read.
- **Removed:**
  - **BREAKING:** `MockTokenVerifier` and the `mock:<uuid>` format, rejected in every environment.
  - `AuthService`, `PartnerRepository` (SeaORM and mock), the `partner` entity and its relation on `event`, and the `DEV_ORGANIZER_ID`/`DEV_VENUE_OWNER_ID` constants.
- **Schema:** a new migration drops only the foreign key `fk_events_organizer_id` (`events.organizer_id` → `partners.id`). Organizers from Auth Service are not rows in `partners`, so without this migration every event they create would fail with `500`. The `partners` table and its seed rows stay until #195 replaces the schema. The merged migrations are not edited.
- **Developer token:** a `dev_token` binary signs a token with the local `JWT_SECRET` (`cargo run --bin dev_token -- [--sub <uuid>] [--role <role>]`), as ADR-007 describes. The Swagger description, README and `.env.example` explain how to use it instead of mock tokens.
- **Tests:** `tests/common/auth.rs` signs real tokens with a test secret. It provides valid organizer tokens, other-role tokens, and the bad tokens behind each `401` case. The router tests build the real verifier, and every protected endpoint has tests for `401`, `403` and, on `PATCH`, `404` for another organizer.

## Capabilities

### New Capabilities

- `authentication`: how Event Service identifies a caller from a bearer token. It covers `HS256` verification with `JWT_SECRET`, the `401`/`403` rules, ownership answered as `404`, public endpoints treating any bad token as anonymous, the required `JWT_SECRET`, and the developer and test tokens.

### Modified Capabilities

None. `openspec/specs/` still has no capability specs, because `tmp01-foundation`, `T-149-ownership-protected-event-update` and `T-151-venue-client-integration` are not archived yet.

Conflict to reconcile at archive time: the `T-149` `event-update` delta says that an organizer who doesn't own the event gets `403`. This change makes it `404` (ADR-007). The `authentication` spec is the one to keep, and `event-update` gets amended when `T-149` is archived.

## Impact

- **Code:**
  - Changed: `src/api/auth.rs`, `src/api/event_api.rs`, `src/service/token_verifier.rs`, `src/service/event_srv.rs`, `src/service/mod.rs`, `src/repository/mod.rs`, `src/model/event.rs`, `src/model/mod.rs`, `src/config.rs`, `src/lib.rs` (`AppState` holds the verifier instead of `AuthService`), `src/main.rs`, `src/openapi.rs`, `src/migration/mod.rs`.
  - Removed: `src/service/auth_srv.rs`, `src/repository/partner_repo.rs`, `src/model/partner.rs`.
  - New:
    - `src/migration/m20261129_000001_drop_events_organizer_fk.rs`
    - `src/bin/dev_token.rs`
    - `tests/common/auth.rs`
    - `tests/auth_test.rs`
  - Also changed:
    - `tests/event_api_test.rs` and `tests/event_service_test.rs` swap mock tokens and `partner::Model` for real tokens and the new identity type. They keep the mock repository until #195 moves them.
- **API:**
  - `401`/`403` descriptions change in `openapi.yml`.
  - `PATCH` gets `404` for another organizer's event.
  - No paths or DTOs change.
- **New crate:** `jsonwebtoken` (9.x). It decodes and validates the `HS256` JWT: it checks the signature, pins the algorithm and validates `exp`, and it signs test and developer tokens. Writing JWT parsing and constant-time HMAC comparison by hand would be riskier and more code. It is the standard Rust JWT crate.
- **Configuration and docs:**
  - `.env.example` and README drop `MOCK_AUTH`.
  - The AGENTS.md variable table marks `JWT_SECRET` as implemented and removes `MOCK_AUTH`.
  - The code-conventions and testing sections of AGENTS.md stop mentioning mock tokens.
- **Deployment (outside this repo):** the Shrine manifest (`malevolent-shrine` `appDefinitions/aura/event-management.yml`, ticket #199) must provide `JWT_SECRET`, the secret Auth Service and Venue Service use. Without it, a release containing this change does not start. `MOCK_AUTH` can be dropped from the manifest.
- **Out of scope:**
  - Forwarding the organizer's token to Venue Service (#196).
  - Owner-only reads of unpublished events and dropping the `partners` table (#195).
  - An issuer check, until Auth Service adds `iss`.
