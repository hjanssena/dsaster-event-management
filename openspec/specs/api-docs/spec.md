# api-docs Specification

## Purpose

Serve Swagger UI and the generated OpenAPI document so people can read and try the API, both directly and behind a gateway that serves the service under a path prefix.

## Requirements

### Requirement: Public API documentation
Event Service SHALL serve Swagger UI at `/swagger-ui/` and the OpenAPI document as JSON at `/api-docs/openapi.json`, without a token, whether or not `PUBLIC_BASE_PATH` is set.

#### Scenario: Spec without a token
- **WHEN** a client requests `/api-docs/openapi.json` without a token
- **THEN** the response is `200` with the OpenAPI document as `application/json`

#### Scenario: Swagger UI without a token
- **WHEN** a client requests `/swagger-ui/` without a token
- **THEN** the response is `200` with the Swagger UI page

#### Scenario: Same routes behind a prefix
- **WHEN** `PUBLIC_BASE_PATH` is `/aura` and a client requests `/api-docs/openapi.json` and `/swagger-ui/`
- **THEN** both answer `200`, because the gateway strips the prefix before the request arrives

### Requirement: Swagger UI loads the spec under the base path
Swagger UI SHALL load the OpenAPI document from `{PUBLIC_BASE_PATH}/api-docs/openapi.json`, and from `/api-docs/openapi.json` when `PUBLIC_BASE_PATH` is not set.

#### Scenario: No base path
- **WHEN** `PUBLIC_BASE_PATH` is not set and a client requests the Swagger UI initializer script
- **THEN** it points to `/api-docs/openapi.json`

#### Scenario: Base path set
- **WHEN** `PUBLIC_BASE_PATH` is `/aura` and a client requests the Swagger UI initializer script
- **THEN** it points to `/aura/api-docs/openapi.json`

### Requirement: Served spec names the base path as its server
When `PUBLIC_BASE_PATH` is set, the document served at `/api-docs/openapi.json` SHALL have exactly one server whose URL is `PUBLIC_BASE_PATH`, so requests sent from Swagger UI go under the prefix. When it is not set, the document SHALL have no `servers` entry.

#### Scenario: Base path set
- **WHEN** `PUBLIC_BASE_PATH` is `/aura` and a client requests `/api-docs/openapi.json`
- **THEN** `servers` is `[{"url": "/aura"}]`

#### Scenario: No base path
- **WHEN** `PUBLIC_BASE_PATH` is not set and a client requests `/api-docs/openapi.json`
- **THEN** the document has no `servers` entry

### Requirement: Generated contract is environment-neutral
The `openapi.yml` written by `generate_openapi` SHALL NOT contain a `servers` entry, whatever `PUBLIC_BASE_PATH` is.

#### Scenario: Generating the contract
- **WHEN** the contract is generated from the API documentation
- **THEN** it has no `servers` entry

### Requirement: Swagger UI redirect keeps the base path
A request to `/swagger-ui` without a trailing slash SHALL be redirected to `{PUBLIC_BASE_PATH}/swagger-ui/`, and to `/swagger-ui/` when `PUBLIC_BASE_PATH` is not set.

#### Scenario: No base path
- **WHEN** `PUBLIC_BASE_PATH` is not set and a client requests `/swagger-ui`
- **THEN** the response is a redirect whose `Location` is `/swagger-ui/`

#### Scenario: Base path set
- **WHEN** `PUBLIC_BASE_PATH` is `/aura` and a client requests `/swagger-ui`
- **THEN** the response is a redirect whose `Location` is `/aura/swagger-ui/`
