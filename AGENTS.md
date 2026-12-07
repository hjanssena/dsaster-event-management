# AGENTS.md

Instructions for AI coding agents working in this repository. Humans should start with [README.md](README.md).

## Project

Event Management microservice for Dsaster. It owns the `EventManagement` sub-domain: event creation, venue assignment, zone pricing, sale scheduling, and event propagation to downstream services.

- Rust (edition 2024), Axum 0.7, SeaORM 1.0 on PostgreSQL, Tokio, utoipa for OpenAPI.
- Target capabilities, contract & ADRs:
  - [docs/event-propagation/capabilities-and-design-event-propagation.md](docs/event-propagation/capabilities-and-design-event-propagation.md)
  - [docs/event-propagation/contract-event-service.md](docs/event-propagation/contract-event-service.md)
  - [docs/event-propagation/adrs-event-propagation.md](docs/event-propagation/adrs-event-propagation.md)
- Architecture: [docs/architecture/architecture.md](docs/architecture/architecture.md). Data model: [docs/architecture/data-model.md](docs/architecture/data-model.md). Components: [docs/component_diagram.md](docs/component_diagram.md).
- Team process (in Spanish): [docs/process/branching.md](docs/process/branching.md), [docs/process/development.md](docs/process/development.md).

## Layout

Strict layered architecture. Each layer only calls the one below it.

```text
src/
├── main.rs        # Wiring: config, DB, migrations, token verifier, api::build_router, api::serve until SIGTERM, span flush
├── lib.rs         # AppState and module exports
├── config.rs      # AppConfig::from_env(), the only place that reads env vars
├── db.rs          # db::connect: pool acquire timeout, UTC sessions, statement_timeout
├── metrics.rs     # OTLP metric export: propagation health, breaker/pool/rejection metrics, /proc/self, service.info (ADR-012)
├── telemetry.rs   # Subscriber: JSON or text lines on stdout, LOG_LEVEL filter, trace ids, OTLP span export (ADR-012)
├── openapi.rs     # ApiDoc: utoipa paths, schemas, Swagger UI
├── api/           # Axum handlers + utoipa::path annotations. No business logic.
│   ├── mod.rs     # build_router: routes + layers() (request guard, request logs, CORS); serve() with graceful shutdown; used by main.rs and tests
│   ├── extract.rs # ApiJson/ApiPath/ApiQuery: every rejection is a JSON 400 (ADR-010)
│   ├── middleware.rs # Request timeout (503), default Retry-After, request_deadline() (ADR-008)
│   └── request_trace.rs # Server span from traceparent, request received/completed logs (ADR-012)
├── service/       # Business rules and validation (event_rules.rs: field limits, C3/C4 checks). No HTTP types.
│                  # Background work: publish_job.rs (ADR-003), outbox_relay.rs + event_publisher.rs (Kafka, ADR-009)
├── repository/    # Data access: EventRepository (SeaORM only, ADR-011), PropagationRepository (job, relay, key purge)
├── model/         # SeaORM entities (event, event_pricing_tier, outbox, idempotency_key) and dtos.rs (contract payloads)
├── core/error.rs  # AppError → HTTP status + {"error": "..."} body
├── migration/     # SeaORM migrations, registered in migration/mod.rs
├── bin/generate_openapi.rs  # Writes openapi.yml
└── bin/dev_token.rs         # Prints a local HS256 token signed with JWT_SECRET
tests/             # Integration tests (API through the router, services directly)
openspec/          # Specs and change proposals (see Spec-driven workflow)
```

## Commands

| Task | Command |
|---|---|
| Start the database and Kafka | `docker compose up -d event-db kafka` |
| Run the service | `cargo run` (needs `.env`, copy from `.env.example`; `LOG_FORMAT=text` for readable logs) |
| Format | `cargo fmt --all` |
| Lint (CI) | `cargo fmt --all -- --check && cargo lint` (or `npm run lint`) |
| Test (CI) | `cargo test` (needs `event-db` running; see ADR-011) |
| Regenerate the API contract | `cargo run --bin generate_openapi` |
| Print a local organizer token | `cargo run --bin dev_token` (`--sub <uuid>`, `--role <role>`) |

`cargo lint` is an alias in `.cargo/config.toml` for `clippy --locked --all-targets -- -D warnings`: any warning fails. Tests need PostgreSQL and, for the outbox relay, Kafka (`docker compose up -d event-db kafka`; ADR-011).

A task is done only when the format check, `cargo lint` and `cargo test` all pass. CI (`.github/workflows/validation.yml`) runs the same commands on every PR to `main` and `testing`.

Environment variables (read only in `src/config.rs`; see ADR-006, ADR-007, ADR-008, ADR-012). Every duration, size and limit must be a positive integer; Event Service refuses to start otherwise, naming every invalid variable.:

| Variable | Default | Status | Purpose |
|---|---|---|---|
| `DATABASE_URL` | required | Implemented | Postgres connection |
| `SERVER_ADDR` | `0.0.0.0:3000` | Implemented | Bind address |
| `VENUE_SERVICE_URL` | `http://localhost:3001` | Implemented (C2) | Venue Service base URL. Calls forward the organizer's own token; there is no mock |
| `JWT_SECRET` | required | Implemented (ADR-007) | `HS256` secret for local JWT verification, in every environment including local and tests. Shared with Auth Service in shared environments (never commit a real one) |
| `TEST_DATABASE_URL` | required by tests | Implemented (ADR-011) | Postgres server the tests create their databases on. Tests only, not read by `src/config.rs` |
| `TEST_KAFKA_BROKERS` | required by the relay tests | Implemented (ADR-011) | Kafka broker the relay tests send to, one topic per test. Tests only, not read by `src/config.rs` |
| `EVENT_VISIBILITY_LEAD_DAYS` | `10` | Implemented (ADR-006) | Days before `sale_starts_at` when an event is published (C6) |
| `EVENT_PUBLISH_JOB_INTERVAL_SECONDS` | `60` | Implemented (ADR-006) | Scheduled publish job interval (ADR-003) |
| `EVENT_PUBLISH_JOB_BATCH_SIZE` | `100` | Implemented (ADR-006) | Events the publish job publishes per run (ADR-003) |
| `OUTBOX_RELAY_INTERVAL_MS` | `1000` | Implemented (ADR-006) | Outbox relay polling interval (ADR-004) |
| `OUTBOX_RELAY_BATCH_SIZE` | `100` | Implemented (ADR-006) | Outbox rows processed per relay read (ADR-004) |
| `EVENTS_PAGE_SIZE_DEFAULT` | `10` | Implemented | Default `per_page` when omitted |
| `EVENTS_PAGE_SIZE_MAX` | `100` | Implemented | Maximum `per_page` accepted (larger values are clamped) |
| `KAFKA_BROKERS` | `localhost:9092` | Implemented (ADR-006) | Kafka bootstrap servers |
| `KAFKA_EVENTS_TOPIC` | `events.lifecycle` | Implemented (ADR-006) | Topic for `EventPublished` and `EventUpdated` (C6) |
| `HTTP_REQUEST_TIMEOUT_MS` | `10000` | Implemented | Total time for one incoming HTTP request |
| `HTTP_RETRY_AFTER_SECONDS` | `2` | Implemented | `Retry-After` on a `503` when no better value is known |
| `PUBLIC_BASE_PATH` | not set | Implemented | Path prefix a gateway serves the service under and strips (e.g. `/aura` in Shrine). Swagger UI and the served OpenAPI spec use it for their URLs; routes stay unprefixed. Starts with `/`, no trailing `/` |
| `VENUE_SERVICE_TIMEOUT_MS` | `2000` | Implemented (ADR-008) | Per-attempt timeout calling Venue Service |
| `RETRY_MAX_ATTEMPTS` | `3` | Implemented (ADR-008) | Total attempts per outgoing call, including the first |
| `RETRY_BASE_DELAY_MS` | `100` | Implemented (ADR-008) | Base delay for exponential backoff with full jitter |
| `RETRY_MAX_DELAY_MS` | `2000` | Implemented (ADR-008) | Longest wait between retry attempts |
| `CIRCUIT_BREAKER_FAILURE_THRESHOLD` | `5` | Implemented (ADR-008) | Consecutive failures (after retries) that open a breaker |
| `CIRCUIT_BREAKER_OPEN_SECONDS` | `30` | Implemented (ADR-008) | Time a breaker stays open before a trial call |
| `KAFKA_MESSAGE_TIMEOUT_MS` | `30000` | Implemented (ADR-008) | Time the Kafka producer tries to deliver one message |
| `OUTBOX_RELAY_MAX_BACKOFF_MS` | `30000` | Implemented (ADR-008) | Longest wait of the outbox relay after failures |
| `DB_POOL_ACQUIRE_TIMEOUT_MS` | `3000` | Implemented | Wait for a pooled database connection |
| `DB_STATEMENT_TIMEOUT_MS` | `5000` | Implemented | Longest single SQL statement |
| `IDEMPOTENCY_KEY_TTL_HOURS` | `24` | Implemented (ADR-008) | Retention time for `Idempotency-Key` records |
| `LOG_FORMAT` | `json` | Implemented (ADR-012) | `json` (one object per line, for Loki) or `text` (readable lines for local runs) |
| `LOG_LEVEL` | `info` | Implemented (ADR-012) | `tracing` filter directive in the `RUST_LOG` syntax (`info`, `warn,eventManagement_api=debug`). `RUST_LOG` is not read |
| `OTEL_EXPORTER_OTLP_ENDPOINT` | not set | Implemented (ADR-012) | OpenTelemetry collector for spans (`<endpoint>/v1/traces`) and metrics (`<endpoint>/v1/metrics`), OTLP/HTTP protobuf. `http://` only. Not set: no export and no metric reader. In Shrine: `http://observability.alloy:4318` |
| `OTEL_SERVICE_NAME` | `event-management` | Implemented (ADR-012) | `service.name` of exported spans and metrics |
| `OTEL_EXPORTER_OTLP_TIMEOUT_MS` | `10000` | Implemented (ADR-012) | One span or metric export attempt, and the longest wait for each final flush at shutdown |
| `OTEL_TRACES_EXPORT_INTERVAL_MS` | `5000` | Implemented (ADR-012) | Longest wait between two span exports |
| `OTEL_TRACES_EXPORT_MAX_QUEUE_SIZE` | `2048` | Implemented (ADR-012) | Spans waiting for export; new ones are dropped while it is full |
| `OTEL_TRACES_EXPORT_BATCH_SIZE` | `512` | Implemented (ADR-012) | Most spans per export, at most the queue size |
| `OTEL_METRICS_EXPORT_INTERVAL_MS` | `60000` | Implemented (ADR-012) | Wait between two metric exports over OTLP/HTTP |

## Code conventions

- **Dependencies are traits.** Services take `Arc<dyn Trait>` for services outside Event Service (`VenueClient`, `TokenVerifier`, the Kafka producer). No new `Mock*` implementations (ADR-011): tests run against real Postgres, real tokens and real Kafka. There are no mocks left: `EventRepository` has only its SeaORM implementation, `TokenVerifier` only `Hs256TokenVerifier`, and `VenueClient` only `HttpVenueClient`, tested against a stub HTTP server.
- **Errors.** Return `AppError` from services and handlers. Use the variant that matches the status code (`BadRequest` 400 for malformed requests, server-owned fields or missing `Idempotency-Key`; `Unauthorized` 401; `Forbidden` 403; `NotFound` 404; `Conflict` 409 for event locked; `UnprocessableEntity` 422 for domain rule violations; `ServiceUnavailable` 503 for timeouts or unavailable dependencies; leave its `Retry-After` empty unless you know a better value, such as an open breaker's remaining time, and the timeout middleware adds `HTTP_RETRY_AFTER_SECONDS`). Never put database or internal error details in a response; `DatabaseError` and `InternalServerError` already log them and return a generic message.
- **Request extractors** (ADR-010). Handlers take `ApiJson`, `ApiPath` and `ApiQuery` from `src/api/extract.rs`, never Axum's `Json`, `Path` or `Query`, so every rejection is a JSON `400`. Request times are `RequestTime` strings parsed in the service: no offset gets `422`, and anything else that is not RFC 3339 gets `400`.
- **Validation** lives in the service layer, not in handlers. Clamp pagination (`page >= 1`, `per_page` between `1` and `EVENTS_PAGE_SIZE_MAX`, defaulting to `EVENTS_PAGE_SIZE_DEFAULT`) the way `EventService::page_and_size` does.
- **Auth.** Protected endpoints take the `Authenticated` extractor from `src/api/auth.rs` (`401` for a missing or rejected token) and pass its `Identity` to the service, which checks the role (`identity.is_organizer()`, `ORGANIZER` without case, else `403`) and ownership (another organizer's event is `404`). Public endpoints take `MaybeAuthenticated`, which treats a missing or invalid token as anonymous and never fails; only the owner can read an unpublished event. Per ADR-007, Auth Service issues `HS256` JWTs (`sub`, `role`, `iat`, `exp`) verified locally by `Hs256TokenVerifier` with `JWT_SECRET` (no runtime call to Auth Service, no user lookup). There are no mock tokens in any environment; locally, `cargo run --bin dev_token` prints a token signed with your `JWT_SECRET`.
- **Never trust the client.** Identity, role and ownership come only from the token the service verifies, never from a body, query or header field. Fields the server owns (`id`, `organizer_id`, `status`, `version`, `published_at`, `created_at`, `updated_at`, zone `name`) are rejected with 400 if a request sends them. Time checks use the server or database clock. See ADR-007 in `docs/event-propagation/adrs-event-propagation.md`.
- **No hardcoded days, durations or limits.** Every one is an environment variable read in `src/config.rs`, with its unit in the name (`_DAYS`, `_SECONDS`, `_MS`). Add it to ADR-006, `.env.example` and the table above. Domain rules (price > 0, date order) stay in code.
- **Resiliency on every call** (ADR-008). Wrap every outgoing call in `service::resilience::Resilience::call`, one `Resilience` per service: it gives each attempt its timeout (shortened to the request deadline), retries `Outcome::Transient` (connection errors, timeouts, 429, 502–504) with exponential backoff and full jitter, and runs the circuit breaker. Return `Outcome::Rejected` for answers that are not the other service's fault (4xx other than 429) and `Outcome::Failure` for faults not worth retrying; an unavailable dependency returns `503` with `Retry-After`, never `500` or `401`. Incoming requests are cut at `HTTP_REQUEST_TIMEOUT_MS` by an Axum middleware that answers `503` (not tower-http's `TimeoutLayer`, which answers `408`). `POST` endpoints that create something require an `Idempotency-Key`; other edits must be safe to repeat.
- **Money is an integer in thousandths of a US dollar** (`1000` = $1.00, `65500` = $65.50): `i64` in Rust, `bigint` in Postgres, a JSON integer in the API and Kafka. Never `f64`, `Decimal` or a string. See ADR-005.
- **Migrations.** Add a new file `src/migration/mYYYYMMDD_NNNNNN_<description>.rs` and register it in `src/migration/mod.rs`. Never edit a migration that is already merged.
- **Routes** are mounted under `/api/v1/events`. `/events` is a compatibility alias; don't add new routes only to the alias.
- Write new code, comments and docs in English. Existing Spanish comments may stay as they are.

## API contract

The OpenAPI document is generated from code, and `openapi.yml` is committed. When you add or change an endpoint or DTO:

1. Add or update its `#[utoipa::path(...)]` annotation in `src/api/` and the `ToSchema`/`IntoParams` derive in `src/model/dtos.rs`.
2. Register new paths and schemas in `ApiDoc` in `src/openapi.rs`.
3. Run `cargo run --bin generate_openapi` and commit the updated `openapi.yml` in the same commit as the change.

Swagger UI is served at `/swagger-ui` and the JSON at `/api-docs/openapi.json`.

## Testing

- Tests run against real PostgreSQL (ADR-011). Start it with `docker compose up -d event-db` and set `TEST_DATABASE_URL` (in `.env` or the shell) to the server with any existing database in the path, for example `postgres://usuario:password@localhost:5432/postgres`. Then run `cargo test`. Without it, database tests fail with these instructions.
- In a test, `let db = common::db::TestDb::new().await;` (add `mod common;` to the test file) gives a database of its own with every migration applied, at `db.conn`. It is dropped when `db` goes out of scope, also when the test fails. The harness builds a template database `event_test_tpl_<hash>` once per migration set; leftover databases are named `event_test_*` and can be dropped by hand.
- Protected endpoints get real `HS256` tokens signed with `TEST_JWT_SECRET` by `tests/common/auth.rs` (`organizer_bearer`, `token_with_role`, `venue_owner_bearer`), and the test router verifies them with `common::auth::verifier()`. `rejected_tokens()` lists every token that must get `401` (expired, wrong secret, `HS512`, `alg: none`, missing claims, non-UUID `sub`, not a JWT, mock token). Authentication tests go in `tests/auth_test.rs`.
- Time comes from real clocks: set times relative to now, and write a past `sale_starts_at` straight into the database to test a locked event.
- API tests go in `tests/event_api_test.rs`. Build the real router on the test database with `common::app(&db.conn)` (or `common::app_with` for other page sizes), then send requests with `tower::ServiceExt::oneshot`.
- Store test data with `tests/common/fixtures.rs`: `draft`, `scheduled`, `published(organizer, days_ahead)` and `started` build valid events, `insert` writes one, and `zone` writes a zone price (optionally soft-deleted). Change fields on the returned model for other states.
- Kafka is real: start it with `docker compose up -d kafka` and set `TEST_KAFKA_BROKERS=localhost:9092`. `tests/common/kafka.rs` gives each test its own topic (`topic()`), a publisher on it (`publisher`, or `unreachable_publisher` for an outage), and reads back what was sent (`read`, `read_extra`). Relay tests go in `tests/outbox_relay_test.rs`; publish job and key purge tests in `tests/publish_job_test.rs`. `read_messages` also returns each message's headers. Tests of the outbox row's trace context and the Kafka trace headers go in `tests/outbox_relay_test.rs`; the publish job and relay run spans and the producer spans in `tests/trace_export_test.rs`; the `kafka send` lines in `tests/observability_test.rs`. `tests/common/trace.rs` has the `traceparent` constants and parser, `stored`/`stored_parent` for an outbox row's context, and `with_trace` to add trace headers to a request.
- Venue Service is a stub HTTP server: `common::venue_stub::VenueStub::start()` serves the recorded responses in `tests/fixtures/venue/` (`add_fixture_venue`, `add_venue`, `add_map`), answers scripted failures (`script`), and logs requests (`received`). Each `Received` keeps the `traceparent` and `tracestate` the client sent (`trace_parent()` parses it). Tests of the Venue call trace headers and `venue call` lines go in `tests/observability_test.rs`; tests of the exported client spans in `tests/trace_export_test.rs`. Build the router with `common::app_with_venue(&db.conn, &stub.url)`. Client and resilience tests go in `tests/venue_client_test.rs`; venue saves in `tests/venue_pricing_test.rs`.
- Spans and metrics are exported to a stub collector, not mocked: `common::otlp_stub::OtlpStub::start()` runs a real OTLP/HTTP receiver on its own thread, decodes each `POST /v1/traces` (`spans()`, `span_of_trace`, `wait_for`) and `POST /v1/metrics` (`metrics()`, `wait_for_metrics`), records every request (`requests()`), and answers scripted failures and delays (`script`). Build the subscriber and exporter with `telemetry::build(&log, &export_to(&stub.url), &fast_retry(), writer)` and install it with `set_default`; build the metric exporter with `metrics::build(&metrics_export_to(&stub.url), &fast_retry(), repo, lead_days, Handle::current())`. Span export tests and the span flush at shutdown go in `tests/trace_export_test.rs`; metric export tests go in `tests/metrics_export_test.rs`; tests that set real `OTEL_*` process variables go in `tests/trace_export_env_test.rs`, which holds a single test.
- Graceful shutdown tests go in `tests/shutdown_test.rs`: they run `api::serve` on a real `127.0.0.1:0` listener and stop it through its shutdown future, as SIGTERM does in `main.rs`.
- Logs are captured, not mocked: `common::logs::capture_json("info")` (or `capture(&LogConfig)`) installs the production subscriber for the test's thread and keeps what it writes; read it with `logs.lines()`, `logs.one(message)` or `logs.with_message(message)`. Keep the returned `Capture` alive while the code under test runs. Log and trace tests go in `tests/observability_test.rs`; wrap a test-only route with `api::layers(router, &http)` to get the production middleware. The test databases turn sqlx statement logging off. A capture keeps a second, no-op dispatcher registered for the process (`keep_interest_shared`): with a single dispatcher, tracing-core caches each callsite's interest from the first thread that reaches it, so a parallel test without a capture would disable that callsite for the tests that capture. Call it too before installing any other thread-local subscriber in a test.
- Authoring tests go in `tests/authoring_test.rs` (create, edit, sales window, scheduling, the lock), `tests/idempotency_test.rs` (`Idempotency-Key`) and `tests/publication_test.rs` (publication and outbox rows, read with SeaORM). Build requests with `common::json_request`/`common::create_request` and send them with `common::send`. To set up an event with a venue and zones directly, use `fixtures::insert` and `fixtures::zone`.
- Service tests go in `tests/event_service_test.rs` and call `EventService` against the test database. Schema guarantees (checks, unique indexes, the migration round trip) go in `tests/storage_test.rs`.
- There is no in-memory repository: every event test runs on PostgreSQL.
- Every new behavior and every error status code an endpoint can return needs a test.

## Branches, commits and PRs

The `commit-msg` hook (husky + `commitlint.config.js`) rejects messages that don't follow these rules.

- **Commit format:** `type(TICKET): subject`
  - `type` is one of `feat`, `fix`, `docs`, `style`, `refactor`, `perf`, `test`, `chore`, `ci`, `build`.
  - `TICKET` is the task ID from the project board (e.g. `VE05T1`, `EV14T01`), or `NA` when there is no ticket. It is required and must match `^[A-Z0-9_-]+$`.
  - The subject has no trailing period.
  - Good: `feat(VE05T1): validate venue exists when creating an event`
  - Rejected: `core(NA): ...` (invalid type), `docs(components diagram): ...` (invalid scope), `feat: add endpoint` (no scope).
- **One commit per task.** Don't bypass the hook with `--no-verify`.
- **Branch name:** `<type>_<TICKET>_<shortDescription>`, e.g. `feat_VE07T1_partner_role_validation` or `docs_NA_update_readme`.
- **Flow:** ticket branch → PR into `testing` → PR from `testing` into `main`. Never commit directly to `main` or `testing`. Use the same format as the commits for the PR title.

## Spec-driven workflow (OpenSpec)

Rule: no code before a spec you have read and approved. `openspec/specs/` describes how the service behaves today; `openspec/changes/` holds work in progress. Project rules for proposals and tasks are in `openspec/config.yaml`. The skills call the `openspec` CLI, so install it first: `npm install -g @fission-ai/openspec@latest`.

1. Create the ticket branch.
2. Propose: `/opsx:propose "VE05T1: <ticket title>"` (Claude Code) or `/openspec-propose` (other agents using `.agents/skills`). Wait for a human to review `proposal.md`, the delta specs and `tasks.md` before applying.
3. Apply: `/opsx:apply`, one commit per task.
4. Open the PR with the change folder included.
5. After merge: `/opsx:archive`, so the deltas are merged into `openspec/specs/`.

If requirements change during implementation, update the spec first and re-plan. Don't agree on changes only in chat.

## Do not

- Run `scripts/bump.sh` or push tags; a tag publishes a release.
- Commit `.env` or real credentials.
- Edit files in `node_modules/`.
- Edit existing migrations, `Cargo.lock` by hand, or `.github/workflows/` unless the ticket asks for it.
- Add a crate without stating why in the proposal.
