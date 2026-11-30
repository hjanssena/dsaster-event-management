# event-reads Specification

## Purpose

Define the public and organizer read endpoints (`GET /api/v1/events`, `GET /api/v1/events/{id}`, `GET /api/v1/events/mine`), contract response shapes, visibility rules (ADR-007), integer USD pricing (ADR-005), and N+1-free query execution.

## ADDED Requirements

### Requirement: Public event list returns upcoming published events soonest first
`GET /api/v1/events` SHALL be public, treating missing or invalid tokens as anonymous, and SHALL return only published events whose show has not started (`event_starts_at > now()`), ordered by `event_starts_at ASC, id ASC`. It SHALL filter only by `venue_id` and `organizer_id` with no `status` filter, and each item SHALL carry integer `min_price` (active zones only) and `"currency": "USD"`.

#### Scenario: Public list excludes drafts, unpublished scheduled events, and past shows
- **WHEN** the database contains a `Draft`, an unpublished `Scheduled` event, a published past event (`event_starts_at <= now()`), and two published upcoming events
- **THEN** `GET /api/v1/events` returns only the two published upcoming events, ordered soonest `event_starts_at` first

#### Scenario: Public list filters by venue_id and organizer_id and ignores status
- **WHEN** `GET /api/v1/events` is called with `venue_id`, `organizer_id`, or an unsupported `status=Draft` parameter
- **THEN** results match `venue_id` and `organizer_id` and still exclude unpublished events

#### Scenario: Public list computes min_price from active zones only with USD currency
- **WHEN** a published upcoming event has active zones priced at `65000` and `30000` plus a soft-deleted zone priced at `10000`
- **THEN** its public list item carries `min_price: 30000` (integer) and `currency: "USD"`

#### Scenario: Public list does not execute N+1 queries
- **WHEN** `GET /api/v1/events` fetches a page of 25 published upcoming events with multiple zones each
- **THEN** the repository executes at most 3 SQL statements total (constant count, independent of page size)

### Requirement: Single event read enforces visibility and contract event object shape
`GET /api/v1/events/{id}` SHALL return the contract `event object` with integer USD prices, UTC timestamps, active string-ID `zones`, `venue_map_version`, `sales_window`, `version`, and `published_at`. Published events SHALL be readable by anyone; unpublished events SHALL be readable only by their owning `ORGANIZER` token, with `404` for everyone else.

#### Scenario: Published event is visible to anonymous and any token
- **WHEN** `GET /api/v1/events/{id}` is called for a published event without a token, with an invalid or expired token, or with another user's token
- **THEN** the response is `200` with the full contract event object and excludes soft-deleted zones

#### Scenario: Unpublished event is visible only to its owning organizer
- **WHEN** `GET /api/v1/events/{id}` is called for a `Draft` or unpublished `Scheduled` event with the owning organizer's valid `ORGANIZER` token
- **THEN** the response is `200` with the full contract event object

#### Scenario: Unpublished event returns 404 to everyone else
- **WHEN** `GET /api/v1/events/{id}` is called for an unpublished event without a token, with an invalid/expired token, with a `VENUE_OWNER` token (even with matching `sub`), or with another organizer's token
- **THEN** the response is `404` with the same error shape as a missing event

### Requirement: Organizer event list returns caller's events most recently updated first
`GET /api/v1/events/mine` SHALL require an `ORGANIZER` token (`401` missing/rejected, `403` other role) and SHALL NOT be mounted under `/events`. It SHALL return only the caller's events across all states, ordered by `updated_at DESC, id DESC`, with an optional `status` filter accepting only `Draft` or `Scheduled` (`400` otherwise).

#### Scenario: Organizer receives all owned events ordered by updated_at descending
- **WHEN** an organizer calls `GET /api/v1/events/mine`
- **THEN** the response is `200` with only that organizer's events in `updated_at DESC, id DESC` order, matching the `/mine` summary shape

#### Scenario: Optional status filter narrows results and rejects unknown values with 400
- **WHEN** an organizer calls `GET /api/v1/events/mine?status=Draft` or `?status=Scheduled`
- **THEN** only matching events owned by the caller are returned
- **AND WHEN** called with an unknown status such as `?status=Published` or `?status=draft`
- **THEN** the response is `400` with a JSON `error` body

#### Scenario: Mine endpoint enforces authentication and organizer role
- **WHEN** `GET /api/v1/events/mine` is called without a token or with a rejected token
- **THEN** the response is `401`
- **AND WHEN** called with a `VENUE_OWNER` token
- **THEN** the response is `403`
