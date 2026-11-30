# idempotent-create Specification

## Purpose

Define how `POST /api/v1/events` uses the `Idempotency-Key` header so a retried create never makes a second draft, per organizer and for `IDEMPOTENCY_KEY_TTL_HOURS` (ADR-007, ADR-008).

## Requirements

### Requirement: Key required
`POST /api/v1/events` SHALL require an `Idempotency-Key` header holding a UUID. A missing or malformed key SHALL get `400`, and no event SHALL be created.

#### Scenario: Missing key
- **WHEN** an organizer creates an event without `Idempotency-Key`
- **THEN** the response is `400` and no event is created

#### Scenario: Malformed key
- **WHEN** an organizer sends `Idempotency-Key: abc`
- **THEN** the response is `400` and no event is created

### Requirement: Repeat returns the first response
A create with a key the organizer already used, within `IDEMPOTENCY_KEY_TTL_HOURS`, and the same request SHALL return the first response's status and body without creating another event. Requests SHALL be compared as parsed, so whitespace and key order do not matter.

#### Scenario: Same key and body
- **WHEN** an organizer sends the same create twice with the same key
- **THEN** both responses are `201` with the same body, and one event exists

#### Scenario: Same request, different formatting
- **WHEN** the repeat has the same fields in another order and spacing
- **THEN** it returns the first response

### Requirement: Same key, different request
A create with a key the organizer already used and a different request SHALL get `422` and create nothing.

#### Scenario: Different name
- **WHEN** an organizer reuses a key with a different `name`
- **THEN** the response is `422` and one event exists

### Requirement: Keys are per organizer
A key SHALL be scoped to the organizer who sent it. Another organizer using the same key SHALL create its own event.

#### Scenario: Two organizers, one key
- **WHEN** two organizers each create an event with the same key
- **THEN** both get `201` with different event ids

### Requirement: Overlapping repeats wait
A repeat that arrives while the first request with its key is still running SHALL wait for it and return its response. If the first request fails, the repeat SHALL create the draft itself.

#### Scenario: Concurrent creates
- **WHEN** an organizer sends the same create with the same key 5 times at once
- **THEN** every response is `201` with the same event id, and one event exists

### Requirement: Rejected creates keep no key
A create that is rejected SHALL store no key, so a corrected retry with the same key creates the draft.

#### Scenario: Corrected retry
- **WHEN** a create gets `422` for a blank `name`, and the organizer resends it with a valid `name` and the same key
- **THEN** the second response is `201`

### Requirement: Keys expire
A key older than `IDEMPOTENCY_KEY_TTL_HOURS` SHALL be treated as unused.

#### Scenario: Expired key
- **WHEN** an organizer reuses a key whose record is older than `IDEMPOTENCY_KEY_TTL_HOURS`
- **THEN** a new event is created

### Requirement: Expired keys are purged
The publish job SHALL delete `Idempotency-Key` records older than `IDEMPOTENCY_KEY_TTL_HOURS` on every run, and SHALL keep younger ones.

#### Scenario: Purge on a run
- **WHEN** the job runs with one key record 25 hours old and one 1 hour old, with `IDEMPOTENCY_KEY_TTL_HOURS` 24
- **THEN** the 25-hour-old record is gone and the 1-hour-old one remains
