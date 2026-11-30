# D-saster - Event Management Microservice

**Short Description:**
Welcome to the **Event Management Microservice** for **Dsaster**. This service owns the `EventManagement` sub-domain. It is responsible for the complete lifecycle of events—including event creation, venue assignment, zone pricing configuration, sale scheduling, and event propagation to downstream services. It provides the foundational event data needed by the high-concurrency sales platform to deliver reliable ticketing experiences.

---

## 🚀 Running Locally

Follow these exact steps to go from a fresh clone to a running service on your local machine. A PostgreSQL database is required to run the service.

### 1. Prerequisites
- **Rust & Cargo**
- **Docker** or **Podman** (to run the local database)

### 2. Environment Configuration
Create your environment variables file:
```bash
cp .env.example .env
```
The local development defaults in `.env.example` include:
```env
SERVER_ADDR=0.0.0.0:3000
DATABASE_URL=postgres://usuario:password@localhost:5432/event_store
VENUE_SERVICE_URL=http://localhost:3001
JWT_SECRET=local-dev-only-not-a-real-secret
```
`JWT_SECRET` is required: the service refuses to start without it. In shared environments it must be the secret Auth Service signs tokens with.

Saving an event's venue (`PUT /api/v1/events/{id}/venue`) reads the venue's seat map from Venue Service at `VENUE_SERVICE_URL`, forwarding your token, so it needs a running Venue Service that shares `JWT_SECRET`. There is no mock; without one, that endpoint answers `503` and every other endpoint works.

Organizer endpoints need an Auth Service token; there are no mock tokens. Locally, print one signed with your `JWT_SECRET`:
```bash
cargo run --bin dev_token                         # organizer 11111111-1111-1111-1111-111111111111, valid 8 h
cargo run --bin dev_token -- --sub <uuid>         # another organizer
cargo run --bin dev_token -- --role VENUE_OWNER   # a non-organizer, gets 403
```
Send it as `Authorization: Bearer <token>`, or paste it into **Authorize** in Swagger UI.
See [.env.example](.env.example) and [ADR-006 / ADR-007 / ADR-008](docs/event-propagation/adrs-event-propagation.md) for all environment variables (including upcoming Event Propagation, Kafka, JWT, and resiliency settings).

### 3. Start the Database and Kafka
Spin up PostgreSQL and a single-node Kafka (the outbox relay sends `events.lifecycle` there; the service still runs without it and keeps messages in the outbox).

**If using Docker:**
```bash
docker compose up -d event-db kafka
```

**If using Podman** (and experiencing `pasta` rootless networking errors), use this direct command:
```bash
podman run -d --name event-db -p 5432:5432 \
  -e POSTGRES_USER=usuario -e POSTGRES_PASSWORD=password \
  -e POSTGRES_DB=event_store \
  --network slirp4netns docker.io/library/postgres:15-alpine
```

### 4. Build and Run
Start the service:
```bash
cargo run
```
If running dockerized:
```bash
docker compose up -d
```
*(The service runs its SeaORM migrations on startup, then starts the publish job and the outbox relay in the background.)*

To run the tests, set `TEST_DATABASE_URL` and `TEST_KAFKA_BROKERS=localhost:9092` (see `.env.example`), then `cargo test`.

### 5. Verify the API
- **Health Check:** `curl http://localhost:3000/health`
- **Swagger UI (Interactive Docs):** [http://localhost:3000/swagger-ui](http://localhost:3000/swagger-ui)
- **OpenAPI JSON Spec:** [http://localhost:3000/api-docs/openapi.json](http://localhost:3000/api-docs/openapi.json)

---

## Documentation

- **API Brief (for Fan/Organizer Frontends, Booking & Search teams):** [docs/event-propagation/contract-brief.md](docs/event-propagation/contract-brief.md)
- **Target Service Contract (HTTP & Kafka `events.lifecycle`):** [docs/event-propagation/contract-event-service.md](docs/event-propagation/contract-event-service.md)
- **Capabilities & Design (C1–C6):** [docs/event-propagation/capabilities-and-design-event-propagation.md](docs/event-propagation/capabilities-and-design-event-propagation.md)
- **Architecture Decision Records (ADR-001 to ADR-011):** [docs/event-propagation/adrs-event-propagation.md](docs/event-propagation/adrs-event-propagation.md)
- **System Architecture, Data Model & Component Diagram:** [docs/architecture/architecture.md](docs/architecture/architecture.md), [docs/architecture/data-model.md](docs/architecture/data-model.md), [docs/component_diagram.md](docs/component_diagram.md)
- **Local Development & Branching Process (Spanish):** [docs/process/development.md](docs/process/development.md), [docs/process/branching.md](docs/process/branching.md)

---

## API Documentation

With the service running (default port `3000`):

- **Swagger UI:** http://localhost:3000/swagger-ui/
- **OpenAPI JSON:** http://localhost:3000/api-docs/openapi.json

Both endpoints are public. Swagger UI supports trying API requests and supplying a bearer token through **Authorize** for protected endpoints.

> **Current vs. Target Contract:** `/swagger-ui` and `openapi.yml` describe the **currently implemented** endpoints on this branch. For the target HTTP & Kafka contract that consuming teams should build against, see [docs/event-propagation/contract-event-service.md](docs/event-propagation/contract-event-service.md).

The served specification is generated from the Utoipa annotations at startup. To export the same specification as `openapi.yml`, run:

```sh
cargo run --bin generate_openapi
```

---

## Publishing a release

From an up-to-date, clean `main` branch, run `scripts/bump.sh` to select and
confirm the next version. The script checks CI and runs tests before pushing
the tag. It also supports `--major`, `--minor`, `--patch`, `--alpha`, and `--beta`.

Pushing a version tag matching `v*.*.*` starts `.github/workflows/release.yml`,
including when the tag is pushed manually. Branch pushes and pull requests do
not publish images. The workflow builds the tagged source before connecting
to Tailscale, logs in to the private registry, and publishes:

`gateway.tail9a6ddb.ts.net:5000/aura-event-management`

| Git tag | Image tags |
| --- | --- |
| `v1.2.3` | `1.2.3`, `1.2`, `1`, `latest` |
| `v0.2.3` | `0.2.3`, `0.2`, `latest` |
| `v1.2.3-alpha` | `1.2.3-alpha` |
| `v1.2.3-beta` | `1.2.3-beta` |

The workflow requires granted tailnet access for the repository's OIDC identity
and these repository Actions secrets (already configured for this repository):
`REGISTRY_USER`, `REGISTRY_PASS`, `TS_OAUTH_CLIENT_ID`, and `TS_OAUTH_AUDIENCE`.
The team lead requests access through the registry access ticket. The registry
uses HTTP inside the encrypted tailnet; the workflow configures Docker for it.

After successful image publication, the workflow creates a GitHub Release with
the generated `openapi.yml` attached. Alpha/beta tags create prereleases and do
not update stable image aliases. If image publication fails, the GitHub Release
job is skipped. Mutable aliases follow publication order, so publishing an older
stable version can move `latest` and its major/minor aliases back to that version.

---

## Working with AI agents (OpenSpec)

We use [OpenSpec](https://github.com/Fission-AI/OpenSpec) for spec-driven development: no code before a spec you have reviewed. Agent conventions are in [AGENTS.md](AGENTS.md).

Install the CLI once: `npm install -g @fission-ai/openspec@latest`

Per ticket, on its branch:

1. `/opsx:propose "VE05T1: <ticket title>"` creates `openspec/changes/<change>/` (proposal, delta specs, tasks). Review it before continuing.
2. `/opsx:apply` implements the tasks, one commit each.
3. Open the PR with the change folder included.
4. After merge, `/opsx:archive` merges the deltas into `openspec/specs/`.

Agents other than Claude Code use the matching skills in `.agents/skills/` (e.g. `/openspec-propose`).

---

## Team: Aura Team

This microservice is developed and maintained by the **Aura Team**:

- **Hugo de Jesús Janssen Aguilar**
- **Emiliano Contreras Gamboa**
- **Edwing Mauricio Molina Chim**
- **Alejandro Magdiel Duran Varela**
- **Alejandro Lopez Maldonado**
- **Osmar Ruben Ciau Martin**
- **Eduardo Alexander Canto Paredes**

---
