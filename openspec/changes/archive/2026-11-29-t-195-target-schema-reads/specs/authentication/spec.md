# Authentication specification delta

## MODIFIED Requirements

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

### Requirement: Organizer role required
Organizer endpoints SHALL require the verified token's `role` to equal `ORGANIZER`, compared without case. A valid token with any other role SHALL get `403`, and the request SHALL change nothing.

#### Scenario: Venue owner token
- **WHEN** `GET /api/v1/events/mine` is called with a valid token whose `role` is `VENUE_OWNER`
- **THEN** the response is `403`

#### Scenario: Role in another case
- **WHEN** `GET /api/v1/events/mine` is called with a valid token whose `role` is `organizer`
- **THEN** the response is `200`

## ADDED Requirements

### Requirement: Caller identity comes only from the token
The organizer acting on a request SHALL be the verified token's `sub`. Event Service SHALL NOT take the organizer's identity from the request body, query string or any other header.

#### Scenario: Own list belongs to the token's subject
- **WHEN** an organizer with token `sub` `S` calls `GET /api/v1/events/mine?organizer_id=<another organizer>`
- **THEN** the response lists only events whose `organizer_id` is `S`

### Requirement: Other organizers' events are hidden
An endpoint that reads an unpublished event, or acts on any event, that the caller does not own SHALL answer `404`, the same as for an event that does not exist, and SHALL leave the event unchanged. This keeps another organizer's event from being revealed.

#### Scenario: Reading another organizer's unpublished event
- **WHEN** an organizer with a valid token calls `GET /api/v1/events/{id}` on an unpublished event whose `organizer_id` is a different organizer
- **THEN** the response is `404` with the same body as for an id that does not exist

## REMOVED Requirements

### Requirement: Identity comes only from the token
**Reason**: Its only scenario creates an event through the legacy `POST /api/v1/events`, which this change removes.
**Migration**: Replaced by "Caller identity comes only from the token", with the same rule. #196 adds a creation scenario to it.

### Requirement: Another organizer's event is not found
**Reason**: Its only scenario edits an event through the legacy `PATCH /api/v1/events/{id}`, which this change removes.
**Migration**: Replaced by "Other organizers' events are hidden", which also covers reading an unpublished event. #196 adds an editing scenario to it.
