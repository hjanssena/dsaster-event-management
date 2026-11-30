# Design: T-194 verify Auth Service tokens

## Context

See proposal.md (Why). The current code that shapes the approach:

- `AuthenticatedPartner` (`src/api/auth.rs`) reads the bearer token, then `AuthService::authenticate` calls `TokenVerifier::verify` (`MockTokenVerifier`, `mock:<uuid>`) and loads a `partner::Model` from `PartnerRepository`. `AppState` holds `auth_service: Arc<AuthService>`.
- `EventService::create_event` and `update_event` take `&partner::Model` and check `role != PartnerRole::Organizer` (`403`). `update_event` answers `403` to a non-owner.
- `events.organizer_id` has `fk_events_organizer_id` to `partners.id` (migration `000001`), and migration `000002` seeds two dev partners.
- `AppConfig` derives `Debug` and has a `Reader` with `required_string`. `AppConfig::from_lookup` collects every problem.
- `tests/event_api_test.rs::create_test_app` builds `AuthService` from the mocks. `tests/event_service_test.rs` builds `partner::Model` values.
- Auth Service signs with Node `jsonwebtoken`: `HS256`, the secret as UTF-8 bytes, payload `{ sub, role }` plus `iat` and `exp`, and no clock tolerance when it verifies.

## Goals / Non-Goals

**Goals**
- One verifier, used by both the required and the optional extractor, so both apply the same checks.
- The role and ownership rules live in `EventService`, as ADR-007 and AGENTS.md require. The extractor only answers "who is calling".
- The legacy endpoints keep working with real tokens until #195 and #196 replace them.

**Non-Goals**
- Keeping the raw token so it can be forwarded to Venue Service (#196 adds it to `Identity` when it needs it).
- Changing any public endpoint's behavior. The optional extractor exists and is tested, but #195 is the first to wire it into handlers.
- Moving the event tests off `MockEventRepository` (#195).

## Decisions

### 1. `Identity` and a synchronous `TokenVerifier` trait

`src/service/token_verifier.rs`:

```rust
pub struct Identity { pub id: Uuid, pub role: String }
impl Identity { pub fn is_organizer(&self) -> bool { self.role.eq_ignore_ascii_case("ORGANIZER") } }

pub trait TokenVerifier: Send + Sync {
    fn verify(&self, token: &str) -> Result<Identity, AppError>;
}

pub struct Hs256TokenVerifier { key: DecodingKey, validation: Validation }
```

- **`role` stays a `String`.** An unknown role still names a valid caller, and its answer is `403`, not `401`. An enum would force a decision on roles Event Service doesn't care about (`FAN`, future roles).
- **Synchronous.** Verification is CPU-only, so the trait drops `async_trait`.
- **Kept as a trait.** AGENTS.md has services take `Arc<dyn Trait>` for outside dependencies. There is only one implementation, as ADR-007 states: no mock.

*Alternative:* keep `AuthService` as a wrapper around the verifier. Rejected: with no partner lookup, it would only forward the call.

### 2. Validation settings

`Validation::new(Algorithm::HS256)` with these settings:
- `algorithms = [HS256]`. `jsonwebtoken` rejects a header with any other `alg`, including `none`, before it checks the signature.
- `set_required_spec_claims(&["exp"])`, with `validate_exp = true`.
- `leeway = 0`, matching Auth Service, which verifies with no clock tolerance. That avoids a new duration variable (ADR-006). The token lives 8 hours, so seconds of clock skew matter only at its very end.
- No `iss` or `aud` check: the token has neither.

The claims are decoded into `struct Claims { sub: String, role: String }`. A missing `role`, or a `sub` that doesn't parse as `Uuid`, becomes `401`. The key is `DecodingKey::from_secret(secret.as_bytes())`, the same UTF-8 bytes Node's library uses.

Every failure maps to `AppError::Unauthorized("Invalid or expired token")`. A missing header maps to `"Missing bearer token"`. The specific reason (`ExpiredSignature`, `InvalidSignature`, ...) is logged at `debug` level and is never sent to the client.

*Alternative:* hand-written HMAC with the `hmac` and `sha2` crates. Rejected: it means more code and more ways to get JWT parsing or constant-time comparison wrong, and no simpler dependency tree.

### 3. Extractors: `Authenticated` and `MaybeAuthenticated`

In `src/api/auth.rs`:
- `Authenticated(pub Identity)`: no header, or a header that isn't `Bearer <non-empty>` → `401 "Missing bearer token"`. Otherwise it returns what `state.token_verifier.verify` returns. This replaces `AuthenticatedPartner`.
- `MaybeAuthenticated(pub Option<Identity>)`: its rejection type is `Infallible`. Any missing, malformed or rejected token is `None`, so a public endpoint can never answer `401` or `403`.

Both use the existing `bearer_token` helper. `AppState` replaces `auth_service` with `token_verifier: Arc<dyn TokenVerifier>`.

### 4. Role and ownership checks stay in `EventService`

`create_event(dto, &Identity)` and `update_event(id, dto, &Identity)`:
- `!identity.is_organizer()` → `403`. This check runs before any lookup, so a venue owner learns nothing about whether an event exists.
- `organizer_id = identity.id`.
- `update_event`: an event that exists with `organizer_id != identity.id` returns the same `NotFound` as a missing id (same message), so the two cannot be told apart.

### 5. Migration that drops only the foreign key

`m20261129_000001_drop_events_organizer_fk`: in `up`, `ALTER TABLE events DROP CONSTRAINT IF EXISTS fk_events_organizer_id`. In `down`, it adds the constraint back with the original cascade rules. Down fails if events exist for organizers who are not in `partners`, which is acceptable for a rollback of a development schema.

- The `partner` entity and the `Partner` relation on `event` are removed from `src/model`. Migrations `000001` and `000002` keep their own `Iden` enums, so they still compile untouched.
- The `partners` table and seed rows stay until #195's schema migration.
- The test template name is a hash of the migration names, so the new migration builds a new template automatically.

*Alternative:* leave the FK until #195. Rejected by the team: creating an event with a real token would answer `500` until #195 merged.

### 6. `JWT_SECRET` in `AppConfig`

- `AppConfig` gets `auth: AuthConfig { jwt_secret: JwtSecret }`, read with `r.required_string("JWT_SECRET")`. A missing or blank value joins the collected problems.
- `JwtSecret` is a newtype whose `Debug` prints `JwtSecret([redacted])` and which exposes `as_bytes()`. That way `#[derive(Debug)]` on `AppConfig` can't leak the secret.
- `mock_auth` and its parsing are removed.
- `config::jwt_secret_from_env() -> Result<JwtSecret, ConfigError>` loads `.env` and reads only `JWT_SECRET`. `dev_token` uses it without needing `DATABASE_URL`, and `src/config.rs` stays the only module that reads the environment.

### 7. `dev_token` binary

`src/bin/dev_token.rs` parses `--sub <uuid>` (default `11111111-1111-1111-1111-111111111111`, the former dev organizer id, so existing local data keeps its owner), `--role <role>` (default `ORGANIZER`) and `--expires-in-seconds <n>` (default `28800`, the Auth Service lifetime). It parses `std::env::args` by hand: three flags don't justify a crate. It prints only the token on stdout. On a missing secret or a bad argument, it writes an error to stderr and exits `1`.

The signing function lives in the library as `token_verifier::sign_token(secret, sub, role, expires_at)`. Both the binary and `tests/common/auth.rs` use it, so the dev token and the test tokens are built the same way, and its round trip through `Hs256TokenVerifier` is unit-tested. That covers the developer-token scenarios without spawning the binary, except the missing-secret case, which tests `jwt_secret_from_env`'s lookup function.

### 8. Test helper `tests/common/auth.rs`

```rust
pub const TEST_JWT_SECRET: &str = "event-service-test-secret";
pub fn verifier() -> Arc<dyn TokenVerifier>;
pub fn organizer_token(sub: Uuid) -> String;               // valid, 1 h
pub fn token_with_role(sub: Uuid, role: &str) -> String;
pub fn expired_token(sub: Uuid) -> String;                  // exp 1 h ago
pub fn wrong_secret_token(sub: Uuid) -> String;
pub fn hs512_token(sub: Uuid) -> String;                    // same secret, HS512
pub fn unsigned_token(sub: Uuid) -> String;                 // alg "none", empty signature
pub fn token_from_claims(claims: serde_json::Value) -> String; // no exp, no role, sub "abc"
pub fn bearer(token: &str) -> String;
```

The unsigned token is built by hand (base64url header `{"alg":"none","typ":"JWT"}`, payload, and a trailing `.`), because `jsonwebtoken` refuses to encode `none`.

`tests/auth_test.rs` holds the router-level `401`/`403`/`404` matrix and the anonymous-public-endpoint tests. It uses `create_test_app`-style wiring and the mock event repository, like `event_api_test.rs`. `MaybeAuthenticated` is tested through a test-only route wrapped in the real state.

## Risks / Trade-offs

- [`JWT_SECRET` differs from Auth Service's] → Every organizer request gets `401`. The deployment ticket (#199) sources it from the same secret. The `401` body never says why, but the `debug` log does.
- [Zero leeway rejects a token right at expiry when the clocks drift] → Effects last seconds out of 8 hours. Raising it later needs a new ADR-006 variable, not a constant.
- [The FK drop runs before #195's schema replacement] → The two migrations are independent. #195 drops `partners` and recreates `events`, and `IF EXISTS` keeps this one safe if the order ever changes.
- [Removing `MOCK_AUTH` breaks a local setup that relies on mock tokens] → `dev_token`, plus updates to the README, `.env.example` and the Swagger description.

## Migration Plan

1. Set `JWT_SECRET` in every environment before deploying: the same value as Auth Service in shared environments, and the `.env.example` value locally. The service refuses to start without it.
2. Deploy. The new migration drops the foreign key at startup.
3. Rollback: deploy the previous image, and run the migration's `down` if the old image's partner lookup is wanted back. Events created by real organizers then block `down`, so delete them or keep the FK dropped.
