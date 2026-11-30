# Venue client specification delta

## REMOVED Requirements

### Requirement: Query live Venue detail path with optional bearer token
**Reason**: `verify_venue_exists` and the fixed `VENUE_SERVICE_TOKEN` are replaced by reading the venue and its seat map with the organizer's forwarded token.
**Migration**: See "Read the latest seat map with the caller's token".

### Requirement: Surface upstream auth and server errors distinctly from missing venues
**Reason**: Each Venue Service answer now has its own mapping, and none of them becomes `500`.
**Migration**: See "Venue Service answers mapped".

## ADDED Requirements

### Requirement: Read the latest seat map with the caller's token
To read a venue's zones, Event Service SHALL request `GET {VENUE_SERVICE_URL}/venues/{venue_id}`, then, when its `latestMapVersion` is at least 1, `GET {VENUE_SERVICE_URL}/venues/{venue_id}/map?version={latestMapVersion}`. Both requests SHALL carry the organizer's own bearer token, and the result SHALL be that map's version and its zones (`id`, `name`).

#### Scenario: Venue with a seat map
- **WHEN** Venue Service returns a venue with `latestMapVersion` 2 and that version's map with zones `z-floor`, `z-balcony` and `z-box`
- **THEN** the client returns version 2 and the three zones with their names, and both requests carried the organizer's token

### Requirement: Venue Service answers mapped
The client SHALL map Venue Service's answers as the contract states:
- `404` on the venue is an unknown venue.
- `latestMapVersion` `0`, or `404` on the map, is a venue without a seat map.
- `401` or `403` is a configuration error, logged and not retried.
- A timeout, connection error, `429` or `5xx` is retried, as `outgoing-call-resilience` states.
No answer SHALL become `500`.

#### Scenario: Unknown venue
- **WHEN** `GET /venues/{id}` answers `404`
- **THEN** the client reports an unknown venue

#### Scenario: Venue without a map
- **WHEN** the venue has `latestMapVersion` `0`, or the map request answers `404`
- **THEN** the client reports a venue without a seat map

#### Scenario: Token rejected by Venue Service
- **WHEN** Venue Service answers `401` or `403`
- **THEN** the call is not retried and the caller gets `503` with `Retry-After`

### Requirement: Large seat maps
A seat map of up to 50,000 seats SHALL be read and parsed within the default `VENUE_SERVICE_TIMEOUT_MS`.

#### Scenario: Map at the size limit
- **WHEN** Venue Service returns a map with 200 zones and 50,000 seats
- **THEN** the client returns its zones within 2000 ms
