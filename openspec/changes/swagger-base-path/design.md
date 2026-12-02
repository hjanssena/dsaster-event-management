# Design

## Context

See proposal.md for why. Today `openapi::swagger_ui()` builds `SwaggerUi::new("/swagger-ui").url("/api-docs/openapi.json", ApiDoc::openapi())` and `api::build_router` merges it. In utoipa-swagger-ui 6.0.0 (axum):

- the URL given to `.url(...)` is both the route that serves the spec and the URL written into `swagger-initializer.js`, unless a `Config` with its own `url` is set;
- `/swagger-ui` gets a fixed `Redirect::to("/swagger-ui/")` registered by the library, so a second route on that path would panic in axum.

`build_router` already takes `&HttpConfig`, and the tests build the router through `tests/common/mod.rs`.

## Goals / Non-Goals

**Goals:**
- Swagger UI works at `{PUBLIC_BASE_PATH}/swagger-ui/` behind a prefix-stripping gateway, including **Try it out**.
- Zero change in behavior when the variable is not set.

**Non-Goals:**
- Serving routes under the prefix (`/aura/api/v1/events` inside the service). The gateway strips it.
- Reading `X-Forwarded-Prefix` per request. Traefik's `stripPrefix` sends it, but trusting a request header for URLs we hand back is avoidable, and one deployment has one prefix.
- Changing the committed `openapi.yml`.

## Decisions

**1. `PUBLIC_BASE_PATH` lives on `HttpConfig`.** It describes how incoming HTTP reaches the service, and `build_router` already receives `HttpConfig`, so no new parameter threads through `main.rs` and the tests. Stored as `String`, empty meaning no prefix. Validated in `config.rs` with a dedicated reader (unset → empty; set → leading `/`, no trailing `/`, unreserved characters only) so mistakes stop startup instead of producing broken URLs. Alternative: normalize (add the leading slash, drop the trailing one). Rejected: silent fixes hide typos in the manifest, and every other variable is strict.

**2. `openapi::swagger_ui(base_path)` builds both the spec and the UI config.** It clones `ApiDoc::openapi()`, sets `servers = [Server::new(base_path)]` when the base path is not empty, registers it at the unprefixed `/api-docs/openapi.json` route, and sets `Config::from(format!("{base_path}/api-docs/openapi.json"))` so the browser fetches through the gateway. `generate_openapi` keeps calling `ApiDoc::openapi()`, which has no servers, so the committed contract does not change. Alternative: relative URLs (`../api-docs/openapi.json`, server `..`) with no variable. Rejected: how Swagger UI joins a relative server URL with each path is not something we control or test, and an explicit value is easy to read in the manifest.

**3. Rewrite the library's redirect instead of replacing it.** A small `map_response` layer on the Swagger UI router changes a `Location: /swagger-ui/` header to `{base_path}/swagger-ui/`. Adding our own `/swagger-ui` route would collide with the library's. Alternative: a relative `Location: swagger-ui/`. Rejected: works, but the absolute value is consistent with the spec URL and simpler to test.

**4. Tests.** Config validation: unit tests in `src/config.rs` next to the existing ones. HTTP behavior: `tests/event_api_test.rs`, using a new `common::app_with_base_path(conn, "/aura")`; the existing helpers pass an empty base path. The environment-neutral contract: a test that `ApiDoc::openapi().servers` is `None`.

## Risks / Trade-offs

- [The variable drifts from the gateway prefix] → Swagger UI breaks again, but the API itself is unaffected. The manifest comment points at both values.
- [Another deployment serves the service at two prefixes] → only one works for Swagger UI. Not a case today; per-request `X-Forwarded-Prefix` would be the follow-up.
- [utoipa-swagger-ui upgrade changes the redirect] → the redirect test fails and shows it.

## Migration Plan

1. Merge and release.
2. In malevolent-shrine, add `PUBLIC_BASE_PATH=/aura` to `appDefinitions/aura/event-management.yml`, bump the pinned image, deploy.
Rollback: remove the variable; the service behaves as today.
