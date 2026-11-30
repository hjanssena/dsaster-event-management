# Validation: T-194 verify Auth Service tokens

Run on 2026-11-29 on branch `feat_T-194_jwt_auth`, against PostgreSQL 15 in a local container (`TEST_DATABASE_URL=postgres://usuario:password@localhost:55433/postgres`).

| Check | Result |
|---|---|
| `cargo fmt --all -- --check` | Pass |
| `cargo lint` | Pass, no warnings |
| `cargo test` | Pass: 37 lib unit, 4 `dev_token`, 17 `auth_test`, 33 `event_api_test`, 28 `event_service_test`, 19 `foundation_test`, 2 `venue_client_test` |
| `openspec validate t-194-verify-auth-tokens --strict` | Valid |
| `openapi.yml` against `cargo run --bin generate_openapi` | No diff |
| Leftover mock authentication in `src` and `tests` | None in code paths. The only matches for `mock:` or `MOCK_AUTH` are tests asserting that a mock token gets `401` and that `MOCK_AUTH=true` changes nothing. The remaining `use_mock` is `MOCK_VENUE_SERVICE`. |
| Changed files against proposal.md (Impact) | Match, plus `Cargo.toml`/`Cargo.lock` (the `jsonwebtoken` crate the proposal names) and `tests/common/mod.rs` (registers `auth`). |
| `dev_token` against a running service (`.env.example` secret, `MOCK_VENUE_SERVICE=true`) | Organizer token: `201`. `--role VENUE_OWNER`: `403`. `mock:<uuid>`: `401` with `Invalid or expired token`. Without `JWT_SECRET`: exit `1`, message names `JWT_SECRET`. |

## Flaky run

In one of seven full `cargo test` runs, `foundation_test::test_dbs_running_at_the_same_time_are_isolated` failed after 60 s. A connection to the local container closed with `UnexpectedEof` while reading a reply. The other six runs passed, and the test passed alone right after. This change does not touch that test or the harness (`tests/common/db.rs`, from TMP01). The local container is reached through Podman's `pasta` port forwarding, which is the likely cause. Keep an eye on it in CI, which uses a service container instead.
