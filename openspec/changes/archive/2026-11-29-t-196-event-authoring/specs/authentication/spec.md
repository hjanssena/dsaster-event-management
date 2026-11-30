# Authentication specification delta

## MODIFIED Requirements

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
