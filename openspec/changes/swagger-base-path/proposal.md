# Proposal: GH-48 Serve Swagger UI behind a gateway path prefix

## Why

In Shrine, Traefik serves Event Service under `/aura` on the shared hosts and strips the prefix (`https://apps.tail9a6ddb.ts.net/aura/swagger-ui/` reaches `/swagger-ui/`). Swagger UI loads there, but it points the browser at absolute paths without the prefix. It fetches the spec from `/api-docs/openapi.json` and gets `404`, and **Try it out** would call `/api/v1/events`, which the gateway no longer routes ([issue #48](https://github.com/hjanssena/dsaster-event-management/issues/48)).

## What Changes

- New optional variable `PUBLIC_BASE_PATH` (for example `/aura`): the path prefix a gateway adds in front of the service. When it is not set, nothing changes.
- Swagger UI loads the spec from `{PUBLIC_BASE_PATH}/api-docs/openapi.json`.
- The spec served at `/api-docs/openapi.json` lists `PUBLIC_BASE_PATH` as its server, so **Try it out** sends requests under the prefix.
- `/swagger-ui` (no trailing slash) redirects to `{PUBLIC_BASE_PATH}/swagger-ui/`.
- Routes do not move: the service still serves `/swagger-ui/`, `/api-docs/openapi.json`, `/health` and `/api/v1/events`, because the gateway strips the prefix.
- The committed `openapi.yml` stays environment-neutral: no `servers` entry.
- An invalid `PUBLIC_BASE_PATH` stops the service at startup, named with the other invalid variables.

No new crate.

## Capabilities

### New Capabilities

- `api-docs`: where Swagger UI and the OpenAPI document are served, and how they behave when the service runs behind a path prefix.

### Modified Capabilities

- `service-configuration`: adds the `PUBLIC_BASE_PATH` variable and its validation.

## Impact

- Code: `src/config.rs` (new field on `HttpConfig`), `src/openapi.rs` (Swagger UI and spec built from the base path), `src/api/mod.rs` (passes it in), `tests/common/mod.rs` (router helpers), `tests/event_api_test.rs`.
- Docs: `.env.example`, ADR-006 variable table, AGENTS.md variable table.
- API: no endpoint or DTO changes. Without `PUBLIC_BASE_PATH`, every response is the same as today.
- Deployment: the Shrine manifest `appDefinitions/aura/event-management.yml` (in malevolent-shrine) sets `PUBLIC_BASE_PATH=/aura` once a release with this change is published.
