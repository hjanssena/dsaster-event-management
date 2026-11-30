# Validation — T-195: Target Data Model and Read Endpoints

Validated on branch `feat_T-195_target_data_model_and_reads` against PostgreSQL 15 (`event-db` via `TEST_DATABASE_URL`).

## Checks Executed

| Check | Command | Result |
|---|---|---|
| OpenSpec strict validation | `npx --yes @fission-ai/openspec@latest validate t-195-target-data-model-and-reads --strict` | Pass (`Change 't-195-target-data-model-and-reads' is valid`) |
| Merged migrations unchanged | `git diff --exit-code origin/testing -- src/migration/m20260101_000001_create_initial_tables.rs src/migration/m20260101_000002_seed_dev_partners.rs src/migration/m20261129_000001_drop_events_organizer_fk.rs` | Pass (0 diff) |
| Legacy entity / mock removal | `grep -rn --exclude-dir=migration --exclude=migration_test.rs "MockEventRepository\|rust_decimal\|event_schedule\|event_sale\|event_media\|event_seat" src tests` | Pass (0 matches) |
| Format check | `cargo fmt --all -- --check` | Pass |
| Clippy lint | `cargo lint` | Pass (0 clippy errors) |
| Full test suite | `cargo test` | Pass (115 passed, 0 failed: 37 unit, 4 `dev_token`, 19 `auth_test`, 13 `event_api_test`, 16 `event_service_test`, 19 `foundation_test`, 5 `migration_test`, 2 `venue_client_test`) |
| OpenAPI contract sync | `cargo run --bin generate_openapi && git diff --exit-code openapi.yml` | Pass (0 diff) |
