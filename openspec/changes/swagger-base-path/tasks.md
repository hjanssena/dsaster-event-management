# Tasks

## 1. Configuration

- [ ] 1.1 Read `PUBLIC_BASE_PATH` into `HttpConfig::public_base_path` in `src/config.rs` (unset → empty; invalid → named startup problem), set it to empty in the `tests/common/mod.rs` router helpers, and document it in `.env.example`, the ADR-006 table and the AGENTS.md variable table. Verify with unit tests in `src/config.rs` for every service-configuration scenario (not set, `/aura`, `/teams/aura`, `aura`, `/aura/`, empty, `/aura?x=1`) and `cargo test --lib config`. Commit: `feat(GH-48): read PUBLIC_BASE_PATH for a gateway path prefix`

## 2. Swagger UI behind the base path

- [ ] 2.1 Build Swagger UI from the base path in `src/openapi.rs` (spec URL in the UI config, `servers` on the served spec, redirect `Location` rewritten) and pass `http.public_base_path` from `api::build_router`; add `common::app_with_base_path`. Verify with tests in `tests/event_api_test.rs` for every api-docs scenario (spec and UI public with and without the base path, initializer URL, `servers` present and absent, redirect with and without the base path, `ApiDoc::openapi()` has no servers), and that `cargo run --bin generate_openapi` leaves `openapi.yml` unchanged (`git diff --exit-code openapi.yml`). Commit: `fix(GH-48): serve Swagger UI under PUBLIC_BASE_PATH`

## 3. Verification

- [ ] 3.1 Run `cargo fmt --all -- --check`, `cargo lint` and `cargo test`; all pass. Commit (only if formatting or lint fixes were needed): `style(GH-48): format and lint`

## Workflow follow-up

- Open the PR from `fix_GH-48_swagger_base_path` into `testing` with this change folder.
- After release, set `PUBLIC_BASE_PATH=/aura` in malevolent-shrine `appDefinitions/aura/event-management.yml` and deploy.
- After merge, run `/opsx:archive`.
