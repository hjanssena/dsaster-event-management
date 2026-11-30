# Event publication specification delta

## ADDED Requirements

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
