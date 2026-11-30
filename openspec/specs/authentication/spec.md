# authentication Specification

## Purpose

Define how Event Service identifies the caller of a request from an Auth Service bearer token, verified locally, and how identity, role and ownership decide whether a request is allowed (ADR-007).

## Requirements

### Requirement: Organizer endpoints require a verified HS256 token
Organizer endpoints SHALL accept only an `Authorization: Bearer <token>` header whose token is a JWT signed with `HS256` and `JWT_SECRET`, with an unexpired `exp`, a UUID `sub` and a string `role`. Any other request SHALL get `401` with a JSON error body that does not say which check failed. No other algorithm SHALL be accepted.

#### Scenario: Valid organizer token
- **WHEN** `GET /api/v1/events/mine` is called with an `HS256` token signed with `JWT_SECRET`, `role` `ORGANIZER`, a UUID `sub` and an `exp` in the future
- **THEN** the response is `200` with the caller's events

#### Scenario: Missing or non-bearer authorization
- **WHEN** an organizer endpoint is called without an `Authorization` header, or with a scheme other than `Bearer`, or with an empty token
- **THEN** the response is `401` with a JSON `error` body

#### Scenario: Expired token
- **WHEN** an organizer endpoint is called with a token whose `exp` is in the past
- **THEN** the response is `401`

#### Scenario: Wrong secret
- **WHEN** an organizer endpoint is called with a token signed with a different secret
- **THEN** the response is `401`

#### Scenario: Other algorithm
- **WHEN** an organizer endpoint is called with a token signed with `HS512` and `JWT_SECRET`, or an unsigned token with `alg` `none`
- **THEN** the response is `401`

#### Scenario: Missing or malformed claims
- **WHEN** an organizer endpoint is called with a correctly signed token that has no `exp`, no `role`, or a `sub` that is not a UUID
- **THEN** the response is `401`

#### Scenario: Not a JWT
- **WHEN** an organizer endpoint is called with a bearer value that is not a JWT
- **THEN** the response is `401`

### Requirement: No mock tokens in any environment
Event Service SHALL reject `mock:<uuid>` bearer values in every environment and with any configuration. No environment variable SHALL enable another way to authenticate.

#### Scenario: Mock token
- **WHEN** an organizer endpoint is called with `Authorization: Bearer mock:11111111-1111-1111-1111-111111111111`
- **THEN** the response is `401`

#### Scenario: Legacy mock flag set
- **WHEN** Event Service starts with `MOCK_AUTH=true` and receives a `mock:<uuid>` token
- **THEN** the response is still `401`

### Requirement: Tokens are verified locally
Event Service SHALL verify tokens with `JWT_SECRET` alone. It SHALL NOT call Auth Service, and SHALL NOT look up the caller in any local table, to accept a token.

#### Scenario: Caller unknown to Event Service
- **WHEN** an organizer endpoint is called with a valid organizer token whose `sub` Event Service has never seen, and no Auth Service is reachable
- **THEN** the token is accepted

### Requirement: Organizer role required
Organizer endpoints SHALL require the verified token's `role` to equal `ORGANIZER`, compared without case. A valid token with any other role SHALL get `403`, and the request SHALL change nothing.

#### Scenario: Venue owner token
- **WHEN** `GET /api/v1/events/mine` is called with a valid token whose `role` is `VENUE_OWNER`
- **THEN** the response is `403`

#### Scenario: Role in another case
- **WHEN** `GET /api/v1/events/mine` is called with a valid token whose `role` is `organizer`
- **THEN** the response is `200`

#### Scenario: Venue owner cannot author
- **WHEN** `POST /api/v1/events`, `PATCH /api/v1/events/{id}`, `PUT /api/v1/events/{id}/sales-window` or `POST /api/v1/events/{id}/schedule` is called with a valid `VENUE_OWNER` token
- **THEN** the response is `403` and no event is created or changed

### Requirement: Public endpoints treat bad tokens as anonymous
Public endpoints SHALL never answer `401` or `403`. A missing, malformed, expired or wrongly signed token, or one with any role, SHALL be treated as an anonymous caller.

#### Scenario: Invalid token on the public list
- **WHEN** `GET /api/v1/events` is called with an expired or wrongly signed bearer token
- **THEN** the response is the same as for the call without a token

#### Scenario: Invalid token on an event read
- **WHEN** `GET /api/v1/events/{id}` is called with a bearer value that is not a JWT
- **THEN** the response is the same as for the call without a token

#### Scenario: Optional authentication
- **WHEN** an endpoint with optional authentication receives a valid organizer token
- **THEN** it identifies the caller by the token's `sub` and `role`
- **AND WHEN** it receives a missing or invalid token
- **THEN** it treats the caller as anonymous and does not answer `401` or `403`

### Requirement: JWT secret required at startup
Event Service SHALL read `JWT_SECRET` and SHALL refuse to start when it is missing or blank, naming `JWT_SECRET` together with any other invalid variable. The secret's value SHALL NOT appear in logs or in the configuration's debug output.

#### Scenario: Secret missing
- **WHEN** Event Service starts without `JWT_SECRET`
- **THEN** it refuses to start and names `JWT_SECRET`

#### Scenario: Secret blank
- **WHEN** Event Service starts with `JWT_SECRET` set to only whitespace
- **THEN** it refuses to start and names `JWT_SECRET`

#### Scenario: Secret not printed
- **WHEN** the loaded configuration is formatted for debugging
- **THEN** the output does not contain the value of `JWT_SECRET`

### Requirement: Developer token tool
The project SHALL provide a command that signs a token with the local `JWT_SECRET` for local development. It SHALL accept an optional subject UUID and role, defaulting to a fixed development organizer and `ORGANIZER`, and SHALL print only the token. A token it prints SHALL be accepted by Event Service configured with the same secret.

#### Scenario: Default developer token
- **WHEN** a developer runs the developer token command with `JWT_SECRET` set
- **THEN** it prints a token that Event Service, configured with the same secret, accepts as an organizer

#### Scenario: Developer token with another role
- **WHEN** a developer runs the command with role `VENUE_OWNER`
- **THEN** the printed token gets `403` on organizer endpoints

#### Scenario: Developer token without a secret
- **WHEN** a developer runs the command without `JWT_SECRET`
- **THEN** it exits with an error that names `JWT_SECRET` and prints no token

### Requirement: Caller identity comes only from the token
The organizer acting on a request SHALL be the verified token's `sub`. Event Service SHALL NOT take the organizer's identity from the request body, query string or any other header.

#### Scenario: Own list belongs to the token's subject
- **WHEN** an organizer with token `sub` `S` calls `GET /api/v1/events/mine?organizer_id=<another organizer>`
- **THEN** the response lists only events whose `organizer_id` is `S`

#### Scenario: Created event belongs to the token's subject
- **WHEN** an organizer with token `sub` `S` creates an event
- **THEN** the event's `organizer_id` is `S`

### Requirement: Other organizers' events are hidden
An endpoint that reads an unpublished event, or acts on any event, that the caller does not own SHALL answer `404`, the same as for an event that does not exist, and SHALL leave the event unchanged. This keeps another organizer's event from being revealed.

#### Scenario: Reading another organizer's unpublished event
- **WHEN** an organizer with a valid token calls `GET /api/v1/events/{id}` on an unpublished event whose `organizer_id` is a different organizer
- **THEN** the response is `404` with the same body as for an id that does not exist

#### Scenario: Changing another organizer's event
- **WHEN** an organizer with a valid token calls `PATCH /api/v1/events/{id}`, `PUT /api/v1/events/{id}/sales-window` or `POST /api/v1/events/{id}/schedule` on another organizer's event
- **THEN** the response is `404` with the same body as for an id that does not exist, and the event is unchanged
