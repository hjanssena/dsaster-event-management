# event-publication Specification

## Purpose

Define when an event becomes public and which outbox rows each accepted change writes, so that consumers receive every public state in version order (C6, ADR-003, ADR-004). Sending the rows to Kafka and the scheduled publish job are specified separately.

## Requirements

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

### Requirement: The publish job publishes at the visibility moment
A job SHALL run every `EVENT_PUBLISH_JOB_INTERVAL_SECONDS` and publish every `Scheduled` event whose `published_at` is null and whose `sale_starts_at` is no later than the database's current time plus `24 * EVENT_VISIBILITY_LEAD_DAYS` hours. Each event SHALL be published in its own transaction that sets `published_at`, increments `version` once and writes one `EventPublished` outbox row holding the full event.

#### Scenario: Event reaches its visibility moment
- **WHEN** the job runs and a `Scheduled` version-3 event's sales start in 9 days, with `EVENT_VISIBILITY_LEAD_DAYS` 10
- **THEN** the event has `published_at` set and `version` 4, and the outbox has one `EventPublished` row with version 4 whose `event` equals `GET /api/v1/events/{id}`

#### Scenario: Not yet visible, drafts and published events
- **WHEN** the job runs with a `Scheduled` event whose sales start in 11 days, a draft, and an event already published
- **THEN** none of them changes and no outbox row is written

### Requirement: Late events are still published
The job SHALL publish a due event even when its sales have already opened, so an event missed during an outage reaches consumers when the job runs again.

#### Scenario: Job down past the opening
- **WHEN** the job runs and a `Scheduled` unpublished event's sales opened yesterday
- **THEN** the event is published with an `EventPublished` row

### Requirement: Job batches
A run SHALL publish at most `EVENT_PUBLISH_JOB_BATCH_SIZE` events. When it publishes that many, the next run SHALL start at once instead of waiting for the interval.

#### Scenario: Backlog larger than the batch
- **WHEN** 5 events are due and `EVENT_PUBLISH_JOB_BATCH_SIZE` is 2
- **THEN** one run publishes 2 events, and the job publishes all 5 without waiting `EVENT_PUBLISH_JOB_INTERVAL_SECONDS` between runs

### Requirement: Each event is published once by any number of jobs
Jobs running at the same time, on one instance or several, SHALL split the due events between them and SHALL publish each event exactly once.

#### Scenario: Two jobs at once
- **WHEN** two job runs start at the same time with 10 due events
- **THEN** every event is published once, with one `EventPublished` row each
