# Venue pricing specification delta

## Purpose

Define how an organizer sets an event's venue and zone prices: every save re-reads the venue's latest seat map, snapshots its zones and map version, and soft-deletes prices that no longer apply (C2, ADR-001, ADR-005).

## ADDED Requirements

### Requirement: Save the venue with its latest seat map
`PUT /api/v1/events/{id}/venue` SHALL take `venue_id` and `zones`, a list of `{venue_zone_id, price}` with `price` required in each entry. It SHALL read the venue's latest seat map from Venue Service on every save, set `venue_id` and `venue_map_version` to that map's version, and answer `200` with the event object, whose `zones` hold one entry per zone of that map.

#### Scenario: First venue
- **WHEN** an organizer saves venue `V`, whose latest map is version 2 with zones `z-floor`, `z-balcony` and `z-box`, pricing `z-floor` at `65000`
- **THEN** the event has `venue_id` `V` and `venue_map_version` 2, and its zones are `z-floor` priced `65000` and `z-balcony` and `z-box` without a price, each with the map's name

#### Scenario: Saved again after a new map version
- **WHEN** the venue publishes map version 3 and the organizer saves the same venue again
- **THEN** `venue_map_version` is 3

### Requirement: Same venue keeps and updates prices
Saving the venue the event already has SHALL match zones by `venue_zone_id`:
- a zone in the request takes the request's price
- a zone left out keeps its current price
- a zone no longer in the latest map is soft-deleted
- a zone new in the map is added without a price, unless the request prices it
Zone names SHALL be refreshed from the map.

#### Scenario: Zone left out
- **WHEN** an organizer saves the same venue pricing only `z-balcony`
- **THEN** `z-floor` keeps its earlier price and `z-balcony` takes the new one

#### Scenario: Zone removed from the map
- **WHEN** the latest map no longer has `z-box`
- **THEN** `z-box` is no longer in the event's zones, and its row is soft-deleted rather than removed

#### Scenario: Zone renamed in the map
- **WHEN** the latest map names `z-floor` "Pit"
- **THEN** the event's `z-floor` is named "Pit"

### Requirement: New venue replaces the prices
Saving a different venue SHALL soft-delete every active zone of the previous venue and add the new venue's zones, priced only as the request says.

#### Scenario: Venue changed
- **WHEN** an event priced at venue `A` is saved with venue `B`
- **THEN** its zones are `B`'s, and `A`'s zone rows are soft-deleted

### Requirement: Duplicate zones take the last entry
When the request lists a `venue_zone_id` more than once, the last entry SHALL win.

#### Scenario: Zone listed twice
- **WHEN** the request prices `z-floor` at `1000` and then at `2000`
- **THEN** `z-floor` is priced `2000`

### Requirement: Rejected saves
These SHALL get `422` and change nothing: a price not greater than 0; a venue Venue Service does not know; a venue without a seat map; a `venue_zone_id` not in the latest map; and a `Scheduled` event left with an unpriced zone. A body that sends a zone `name`, or any other field it does not accept, SHALL get `400`.

#### Scenario: Price not greater than zero
- **WHEN** a zone is priced `0` or `-5`
- **THEN** the response is `422`

#### Scenario: Unknown venue
- **WHEN** Venue Service answers `404` for the venue
- **THEN** the response is `422` saying the venue does not exist

#### Scenario: Venue without a seat map
- **WHEN** the venue's `latestMapVersion` is `0`
- **THEN** the response is `422` saying the venue has no seat map

#### Scenario: Zone not in the map
- **WHEN** the request prices `z-vip`, which the latest map does not have
- **THEN** the response is `422` naming `z-vip`

#### Scenario: Scheduled event with an unpriced zone
- **WHEN** a `Scheduled` event is saved with a new venue and not every zone is priced
- **THEN** the response is `422` and the event keeps its venue and prices

#### Scenario: Zone name in the request
- **WHEN** a zone entry carries `name`
- **THEN** the response is `400`

### Requirement: Venue saves follow the edit rules
A venue save SHALL be an edit: it SHALL get `404` for another organizer's or an unknown event, `403` for a non-organizer, and `409` once a `Scheduled` event's sales have opened. Each accepted save SHALL increment `version` once, and SHALL write `EventUpdated` when the event is published.

#### Scenario: Save after sales opened
- **WHEN** an organizer saves the venue of a `Scheduled` event whose sales opened
- **THEN** the response is `409` and the event is unchanged

#### Scenario: Save on a published event
- **WHEN** an organizer reprices a zone of a published event before sales open
- **THEN** `version` increases by 1 and the outbox gets one `EventUpdated` row whose event carries the new price

#### Scenario: Price then schedule
- **WHEN** an organizer saves a venue with every zone priced, then schedules a complete draft
- **THEN** the schedule succeeds
