# Event publication specification delta

## Purpose

Define when an event becomes public and which outbox rows each accepted change writes, so that consumers receive every public state in version order (C6, ADR-003, ADR-004). Sending the rows to Kafka and the scheduled publish job are specified separately.

## ADDED Requirements

### Requirement: Unpublished events write no outbox rows
Creating, editing or scheduling an event that does not become published SHALL write no outbox row.

#### Scenario: Draft edits
- **WHEN** an organizer creates a draft, patches it and sets its window
- **THEN** the outbox has no row for the event

#### Scenario: Scheduled before the visibility moment
- **WHEN** an organizer schedules an event whose sales start more than `EVENT_VISIBILITY_LEAD_DAYS` days from now
- **THEN** `published_at` stays null and the outbox has no row for the event

### Requirement: A request publishes at the visibility moment
When scheduling, or an edit of a `Scheduled` unpublished event, leaves `sale_starts_at` within `EVENT_VISIBILITY_LEAD_DAYS` days of the database's current time, the same transaction SHALL set `published_at` and write one `EventPublished` outbox row. `version` SHALL be incremented once for the request.

#### Scenario: Scheduling inside the lead time
- **WHEN** an organizer schedules a version-4 draft whose sales start in 9 days, with `EVENT_VISIBILITY_LEAD_DAYS` 10
- **THEN** the response has `published_at` set and `version` 5, and the outbox has one `EventPublished` row with version 5

#### Scenario: Window moved inside the lead time
- **WHEN** an organizer moves the window of a `Scheduled` unpublished event to start in 3 days
- **THEN** the event is published and the outbox has one `EventPublished` row with the event's new version

### Requirement: Edits of published events write EventUpdated
Each accepted edit or window change of a published event SHALL write one `EventUpdated` outbox row in the same transaction, with the event's new version.

#### Scenario: Edit after publication
- **WHEN** an organizer patches the `description` of a published event before sales open
- **THEN** the outbox gets one `EventUpdated` row whose version equals the event's new version

### Requirement: Publication is final
An edit of a published event SHALL NOT clear or change `published_at`, also when it moves the sales window later than the visibility moment.

#### Scenario: Window moved later
- **WHEN** an organizer moves the window of a published event 30 days later
- **THEN** `published_at` is unchanged and the outbox gets an `EventUpdated` row

### Requirement: Outbox payload holds the full event
Each outbox row's payload SHALL be the message envelope: `type`, `event_id`, `version`, `occurred_at` and `event`. `event` SHALL be the event object at that version, with its active zones, as `GET /api/v1/events/{id}` returns it.

#### Scenario: Payload of an EventUpdated row
- **WHEN** a published event with two active zones and one soft-deleted zone is edited
- **THEN** the row's payload has `type` `EventUpdated`, `event_id` and `version` matching the row, an `occurred_at` UTC time, and `event` equal to the event object after the edit, with the two active zones

### Requirement: Rejected changes write nothing
A request that gets `400`, `404`, `409` or `422` SHALL write no outbox row.

#### Scenario: Locked edit of a published event
- **WHEN** an organizer patches a published event after its sales opened
- **THEN** the response is `409` and the outbox has no new row
