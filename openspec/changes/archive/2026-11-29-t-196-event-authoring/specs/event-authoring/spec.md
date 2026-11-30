# Event authoring specification delta

## Purpose

Define how an organizer creates a draft, edits its show details, sets its sales window and schedules it, which values are accepted, when an event locks, and how each accepted change is versioned (C1, C3, C4, C5, ADR-002, ADR-004, ADR-007).

## ADDED Requirements

### Requirement: Create a draft
`POST /api/v1/events` SHALL create an event in `Draft` with `version` `1`, owned by the caller, and answer `201` with the event object. Only `name` SHALL be required; `artist`, `tour`, `support_acts`, `event_starts_at`, `doors_open_at`, `description` and `poster_url` MAY be sent.

#### Scenario: Name only
- **WHEN** an organizer creates an event with only `name` and an `Idempotency-Key`
- **THEN** the response is `201` with `status` `Draft`, `version` `1`, the caller as `organizer_id`, and null or empty show details

#### Scenario: Name and show details
- **WHEN** an organizer creates an event with `name`, `artist`, `tour`, two `support_acts`, `event_starts_at`, `doors_open_at`, `description` and `poster_url`
- **THEN** the response is `201` and the event object holds every value sent, with `support_acts` in the order sent

#### Scenario: Missing name
- **WHEN** an organizer creates an event without `name`
- **THEN** the response is `422` and no event is created

### Requirement: Field limits
Text fields SHALL be trimmed of leading and trailing whitespace before they are checked and saved. A value outside the contract's limits SHALL get `422` naming the field: `name` 1–200 characters; `artist` and `tour` 1–200 characters or null; at most 20 `support_acts`, each 1–200 characters; `description` at most 5,000 characters or null; `poster_url` an absolute `https://` URL of at most 2,048 characters or null.

#### Scenario: Whitespace trimmed
- **WHEN** an organizer sends `name` `"  Night Show  "`
- **THEN** the event's `name` is `"Night Show"`

#### Scenario: Blank or too long text
- **WHEN** an organizer sends `name` `"   "`, a 201-character `artist`, a blank `tour`, or a 5,001-character `description`
- **THEN** each request gets `422` naming the field

#### Scenario: Support acts limits
- **WHEN** an organizer sends 21 `support_acts`, or one blank support act
- **THEN** the response is `422` naming `support_acts`

#### Scenario: Poster URL
- **WHEN** an organizer sends `poster_url` `http://cdn.example.com/p.jpg`, `cdn.example.com/p.jpg`, or an `https://` URL longer than 2,048 characters
- **THEN** each request gets `422` naming `poster_url`

### Requirement: Show times
`event_starts_at` and `doors_open_at` SHALL be RFC 3339 times with an offset, stored in UTC. `doors_open_at` SHALL NOT be later than `event_starts_at`, and `event_starts_at` SHALL NOT be earlier than the sales window's `ends_at`. A violation SHALL get `422`.

#### Scenario: Time without offset
- **WHEN** an organizer sends `event_starts_at` `2099-12-01T20:00:00`
- **THEN** the response is `422`

#### Scenario: Doors after the show
- **WHEN** an organizer sends `doors_open_at` later than `event_starts_at`
- **THEN** the response is `422`

#### Scenario: Show before the end of sales
- **WHEN** an organizer moves `event_starts_at` earlier than the event's sales window `ends_at`
- **THEN** the response is `422` and the event is unchanged

### Requirement: Partial edits
`PATCH /api/v1/events/{id}` SHALL change only the fields the body contains and answer `200` with the event object. A field set to `null` SHALL be cleared, except `name`, which SHALL get `422`. A body with no fields SHALL get `400`.

#### Scenario: Omitted fields stay
- **WHEN** an organizer patches only `artist` on a draft with a `tour`
- **THEN** `artist` changes and `tour` stays

#### Scenario: Null clears
- **WHEN** an organizer patches `tour` to `null`
- **THEN** the event's `tour` is null

#### Scenario: Null name
- **WHEN** an organizer patches `name` to `null`
- **THEN** the response is `422`

#### Scenario: Empty body
- **WHEN** an organizer sends `PATCH` with `{}`
- **THEN** the response is `400`

### Requirement: Scheduled events stay schedulable
An edit of a `Scheduled` event SHALL NOT clear `artist` or `event_starts_at`; such an edit SHALL get `422` and change nothing.

#### Scenario: Clearing the artist of a scheduled event
- **WHEN** an organizer patches `artist` to `null` on a `Scheduled` event whose sales have not opened
- **THEN** the response is `422` and the event is unchanged

### Requirement: Server-owned and unknown fields rejected
A create or edit body that contains `id`, `organizer_id`, `status`, `version`, `published_at`, `created_at`, `updated_at`, or any field the endpoint does not accept SHALL get `400` and change nothing.

#### Scenario: Server-owned field
- **WHEN** an organizer sends `status` `Scheduled` or `organizer_id` in a `POST` or `PATCH` body
- **THEN** the response is `400` and nothing is created or changed

#### Scenario: Unknown field
- **WHEN** an organizer sends `date` in a `PATCH` body
- **THEN** the response is `400`

### Requirement: Sales window
`PUT /api/v1/events/{id}/sales-window` SHALL set `starts_at` and `ends_at`, both required, when `now < starts_at < ends_at <= event_starts_at` holds by the server's clock, and answer `200` with the event object. A window that breaks the order, or an event without `event_starts_at`, SHALL get `422`.

#### Scenario: Valid window
- **WHEN** an organizer sets a window starting tomorrow and ending before the show
- **THEN** the response is `200` and `sales_window` holds both times

#### Scenario: Window in the past or out of order
- **WHEN** the window starts in the past, ends before it starts, or ends after `event_starts_at`
- **THEN** each request gets `422` and the event is unchanged

#### Scenario: No show start yet
- **WHEN** an organizer sets a window on a draft without `event_starts_at`
- **THEN** the response is `422`

#### Scenario: Missing time
- **WHEN** an organizer sends a window without `ends_at`
- **THEN** the response is `400`

### Requirement: Schedule only when every check passes
`POST /api/v1/events/{id}/schedule` SHALL move a `Draft` to `Scheduled`, incrementing `version`, only when these checks pass, in this order: `artist` set; `event_starts_at` set; venue set; at least one active zone; every active zone priced; sales window set; sales window `starts_at` later than now. The first failing check SHALL be named in a `422` error, and the event SHALL stay a `Draft`.

#### Scenario: Complete draft
- **WHEN** an organizer schedules a draft with an artist, show start, venue, priced zones and a future sales window
- **THEN** the response is `200` with `status` `Scheduled` and `version` increased by 1

#### Scenario: Each failing check
- **WHEN** an organizer schedules a draft that fails exactly one check
- **THEN** the response is `422`, its `error` names that check, and the event stays a `Draft`

#### Scenario: No zones
- **WHEN** an organizer schedules a draft whose venue has no active zones
- **THEN** the response is `422` naming the zones check

### Requirement: Scheduling again is a no-op
Scheduling an event that is already `Scheduled` SHALL answer `200` with the event unchanged, without changing `version`, while its sales have not opened.

#### Scenario: Repeat schedule
- **WHEN** an organizer schedules an event that is already `Scheduled` before its sales open
- **THEN** the response is `200` and `version` is unchanged

### Requirement: Locked after sales open
A `Scheduled` event whose `sale_starts_at` has passed by the database clock SHALL reject every edit, sales window change and scheduling with `409`, and SHALL stay unchanged. A `Draft` SHALL never be locked. The lock check and the write SHALL be one statement, so a request that races the opening cannot slip through.

#### Scenario: Edit after sales open
- **WHEN** an organizer patches, changes the window of, or schedules a `Scheduled` event whose sales opened yesterday
- **THEN** each request gets `409` and the event is unchanged

#### Scenario: Race with the opening
- **WHEN** an organizer patches a `Scheduled` event whose `sale_starts_at` was a moment in the future when it was read, after the database clock passes it
- **THEN** the response is `409`

#### Scenario: Draft past its window
- **WHEN** an organizer patches a `Draft` whose `sale_starts_at` has passed
- **THEN** the response is `200`

### Requirement: Every change increments the version once
Each accepted edit, sales window change and scheduling SHALL increment `version` by exactly 1. A rejected request SHALL leave `version` unchanged.

#### Scenario: Two edits
- **WHEN** an organizer creates a draft and then patches it twice
- **THEN** the versions returned are `1`, `2` and `3`

#### Scenario: Rejected edit
- **WHEN** an edit gets `422` or `409`
- **THEN** the event's `version` is unchanged

### Requirement: Unknown events
An organizer endpoint that acts on an id that does not exist SHALL answer `404`.

#### Scenario: Patch unknown id
- **WHEN** an organizer patches an id that does not exist
- **THEN** the response is `404`
