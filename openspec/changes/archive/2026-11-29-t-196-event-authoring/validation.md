# Validation: T-196 event authoring

Run on 2026-11-29 on branch `feat_T-196_event_authoring`, against PostgreSQL 15 in a local container (`TEST_DATABASE_URL=postgres://usuario:password@localhost:55433/postgres`).

| Check | Result |
|---|---|
| `cargo fmt --all -- --check` | Pass |
| `cargo lint` | Pass, no warnings |
| `cargo test` | 196 passed:<br>- 59 lib unit (35 new in `event_rules.rs` and `dtos.rs`), 4 `dev_token`<br>- 17 `auth_test`, 28 `authoring_test`, 24 `event_api_test`, 7 `event_service_test`<br>- 24 `foundation_test`, 9 `idempotency_test`, 9 `publication_test`<br>- 13 `storage_test`, 2 `venue_client_test` |
| `openspec validate t-196-event-authoring --strict` | Valid |
| `openapi.yml` against `cargo run --bin generate_openapi` | No diff |
| Changed files against proposal.md (Impact) | Match. `tests/common/mod.rs` also gained the request helpers `send`, `json_request`, `create_request` and `event_count`. |
| New packages in `Cargo.lock` | None. `sha2` 0.10 was already built through `sqlx`, and only becomes a direct dependency. |
| Live service on an empty database, with a `dev_token` token | Create: `201`, `Draft`, version 1.<br>Repeat with the same key: `201` with the identical body, still one event.<br>`PATCH` artist: `200`, version 2.<br>`PUT` sales window: `200`, version 3.<br>Schedule: `422 "a venue is required to schedule"`, as expected until venues can be saved (#197).<br>The outbox stayed empty. |

## Intermittent failure

One full `cargo test` run reported 1 failed test, but its name was not captured, because that run printed totals only. The next 7 full runs, 6 of them with `--no-fail-fast` and output kept, all passed. The likely cause is the known intermittent connection drop in `foundation_test::test_dbs_running_at_the_same_time_are_isolated`, recorded in T-194's validation, but this is not confirmed. Watch CI for a timing-sensitive test from this change (the 5-way concurrent create or the 1-second lock race).
