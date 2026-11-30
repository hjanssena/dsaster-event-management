# Event reads specification delta

## Purpose

Define how events are read: the public list of upcoming published events, one event by id with owner-only visibility of unpublished events, the organizer's own list, and the shapes these endpoints return (C1, C6, ADR-005, ADR-007).

## ADDED Requirements

### Requirement: Public list shows upcoming published events
`GET /api/v1/events` SHALL return only events with a `published_at` whose `event_starts_at` is later than the database's current time, ordered by `event_starts_at` ascending and then `id`. Drafts, scheduled events not yet published, and events whose show has started SHALL NOT be listed.

#### Scenario: Only upcoming published events
- **WHEN** the database holds a draft, a scheduled unpublished event, a published event whose show has started, and two published upcoming events
- **THEN** the list contains only the two published upcoming events, the sooner show first

#### Scenario: Status parameter has no effect
- **WHEN** a client calls `GET /api/v1/events?status=Draft`
- **THEN** the response is the same as without `status`, listing only published upcoming events

### Requirement: Public list filters
`GET /api/v1/events` SHALL accept optional `venue_id` and `organizer_id` filters, combined with each other and with the visibility rule. A malformed filter value SHALL get `400`.

#### Scenario: Filter by venue
- **WHEN** a client calls `GET /api/v1/events?venue_id=V`
- **THEN** only published upcoming events at venue `V` are listed

#### Scenario: Filter by organizer
- **WHEN** a client calls `GET /api/v1/events?organizer_id=O`
- **THEN** only published upcoming events owned by `O` are listed

#### Scenario: Malformed filter
- **WHEN** a client calls `GET /api/v1/events?venue_id=abc`
- **THEN** the response is `400` with the JSON error body

### Requirement: Public list item shape
Each public list item SHALL carry `id`, `name`, `artist`, `event_starts_at`, `venue_id`, `poster_url`, `min_price`, `currency` and `sales_window`. `min_price` SHALL be the lowest price among the event's active zones, as an integer in thousandths of a US dollar, and SHALL ignore soft-deleted zones. `currency` SHALL be `USD`.

#### Scenario: Lowest active price
- **WHEN** a published event has active zones priced `65000` and `30000` and a soft-deleted zone priced `1000`
- **THEN** its list item has `min_price` `30000` and `currency` `USD`

### Requirement: List pages run a fixed number of queries
Building a page of either list SHALL run the same number of database statements whatever the number of events on the page.

#### Scenario: Larger page, same statements
- **WHEN** the public list is read once with 1 published event and once with 15
- **THEN** both reads run the same number of SQL statements

### Requirement: Paginated envelope
Both lists SHALL return `items`, `page`, `per_page`, `total_items` and `total_pages`, with `page` and `per_page` following the configured page sizes.

#### Scenario: Second page
- **WHEN** 3 events match and a client asks for `page=2&per_page=2`
- **THEN** the response has 1 item, `page` 2, `per_page` 2, `total_items` 3 and `total_pages` 2

### Requirement: Published event readable by anyone
`GET /api/v1/events/{id}` SHALL return a published event to any caller, with or without a token, also after its show has started.

#### Scenario: Anonymous read of a published event
- **WHEN** a caller without a token reads a published event
- **THEN** the response is `200` with the event object

#### Scenario: Published event whose show has started
- **WHEN** a caller reads a published event whose `event_starts_at` has passed
- **THEN** the response is `200`

### Requirement: Unpublished event readable only by its owner
`GET /api/v1/events/{id}` SHALL return an unpublished event (a draft, or a scheduled event before publication) only to a valid `ORGANIZER` token whose `sub` is the event's `organizer_id`. Every other caller SHALL get `404`, the same response as for an id that does not exist.

#### Scenario: Owner reads a draft
- **WHEN** the owner reads its draft with a valid organizer token
- **THEN** the response is `200` with the event object

#### Scenario: Others cannot read a draft
- **WHEN** a draft is read without a token, with an invalid token, with another organizer's token, or with a `VENUE_OWNER` token whose `sub` is the event's `organizer_id`
- **THEN** the response is `404`

#### Scenario: Unknown id
- **WHEN** a caller reads an id that does not exist
- **THEN** the response is `404`

### Requirement: Event object shape
`GET /api/v1/events/{id}` SHALL return the contract's event object: `id`, `version`, `status`, `organizer_id`, `name`, `artist`, `tour`, `support_acts`, `event_starts_at`, `doors_open_at`, `description`, `poster_url`, `venue_id`, `venue_map_version`, `currency`, `zones`, `sales_window`, `published_at`, `created_at` and `updated_at`. Times SHALL be UTC. Prices SHALL be integers. Unset fields SHALL be `null`, `support_acts` SHALL be an array, and `sales_window` SHALL be `null` until both window times are set.

#### Scenario: Published event fields
- **WHEN** a published event with zones, a sales window and two support acts is read
- **THEN** every field above is present, `zones` holds each active zone's `venue_zone_id`, `name` and integer `price`, `sales_window` holds `starts_at` and `ends_at`, `support_acts` keeps billing order, and times end in `Z`

#### Scenario: Draft fields
- **WHEN** the owner reads a draft with only a name
- **THEN** `artist`, `venue_id`, `venue_map_version`, `event_starts_at` and `sales_window` are `null`, `support_acts` and `zones` are empty arrays, `status` is `Draft` and `version` is `1`

#### Scenario: Soft-deleted zones hidden
- **WHEN** an event has a soft-deleted zone
- **THEN** that zone is not in `zones`

### Requirement: Organizer's own list
`GET /api/v1/events/mine` SHALL require an organizer token and return the caller's events in any state, ordered by `updated_at` descending and then `id`. Each item SHALL carry `id`, `version`, `status`, `name`, `artist`, `event_starts_at`, `venue_id`, `poster_url`, `sales_window`, `published_at` and `updated_at`.

#### Scenario: Own events in any state
- **WHEN** an organizer with a draft, a scheduled unpublished event and a published event calls `GET /api/v1/events/mine`
- **THEN** all three are listed, most recently updated first, and no other organizer's event is listed

#### Scenario: Status filter
- **WHEN** the organizer calls `GET /api/v1/events/mine?status=Draft`
- **THEN** only its drafts are listed

#### Scenario: Unknown status
- **WHEN** the organizer calls `GET /api/v1/events/mine?status=Published`
- **THEN** the response is `400` with the JSON error body

### Requirement: Event authoring endpoints absent
The legacy `POST /api/v1/events` and `PATCH /api/v1/events/{id}` SHALL NOT be served until the contract's authoring endpoints replace them.

#### Scenario: Legacy create
- **WHEN** a client sends `POST /api/v1/events`
- **THEN** the response is `405`
