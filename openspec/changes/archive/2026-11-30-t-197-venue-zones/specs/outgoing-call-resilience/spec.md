# Outgoing call resilience specification delta

## Purpose

Define how Event Service calls another service so that a slow or failing dependency never holds a request past its deadline and never surfaces as `500`: per-attempt timeouts, retries with backoff and jitter, a circuit breaker, and `503` with `Retry-After` (ADR-008).

## ADDED Requirements

### Requirement: Retry transient failures
A call SHALL be retried after a timeout, a connection error, `429`, `502`, `503` or `504`, up to `RETRY_MAX_ATTEMPTS` attempts in total. It SHALL NOT be retried after any other `4xx`.

#### Scenario: Retry then success
- **WHEN** Venue Service answers `503` once and then `200`
- **THEN** the call succeeds after 2 attempts

#### Scenario: No retry on a client error
- **WHEN** Venue Service answers `404`
- **THEN** the call makes 1 attempt

### Requirement: Backoff with full jitter
The wait before retry `n` SHALL be a random duration between 0 and `RETRY_BASE_DELAY_MS * 2^n`, capped at `RETRY_MAX_DELAY_MS`. When Venue Service sends `Retry-After`, the wait SHALL be at least that long.

#### Scenario: Waits stay within the cap
- **WHEN** a call is retried with `RETRY_BASE_DELAY_MS` 100 and `RETRY_MAX_DELAY_MS` 300
- **THEN** every wait is between 0 and 300 ms

#### Scenario: Retry-After respected
- **WHEN** Venue Service answers `429` with `Retry-After: 1`
- **THEN** the next attempt starts at least 1 second later

### Requirement: Retries stay within the request deadline
A call made while handling a request SHALL NOT start an attempt that could not finish before the request's deadline. Each attempt's timeout SHALL be the shorter of the per-attempt timeout and the time left.

#### Scenario: Deadline too close for another attempt
- **WHEN** a call fails and the time left before the request's deadline is shorter than the next wait plus one attempt
- **THEN** no further attempt is made and the caller gets `503`

### Requirement: Exhausted retries give 503
When every attempt fails, the caller SHALL get `503` with `Retry-After`, never `500`.

#### Scenario: Venue Service down
- **WHEN** Venue Service answers `503` to every attempt
- **THEN** the response is `503` with `Retry-After` and a JSON error body

### Requirement: Circuit breaker
Each called service SHALL have one circuit breaker per process. It SHALL open after `CIRCUIT_BREAKER_FAILURE_THRESHOLD` consecutive failed calls, counted after retries. 4xx answers other than `429` SHALL NOT count as failures. While open, calls SHALL fail at once with `503` and a `Retry-After` of the remaining open time. After `CIRCUIT_BREAKER_OPEN_SECONDS`, one trial call SHALL be allowed: success closes the breaker, and failure opens it again.

#### Scenario: Breaker opens
- **WHEN** `CIRCUIT_BREAKER_FAILURE_THRESHOLD` calls in a row fail
- **THEN** the next call gets `503` without contacting Venue Service, with `Retry-After` no greater than `CIRCUIT_BREAKER_OPEN_SECONDS`

#### Scenario: Trial call closes the breaker
- **WHEN** the open time has passed and the trial call succeeds
- **THEN** the breaker closes and later calls reach Venue Service

#### Scenario: Trial call fails
- **WHEN** the open time has passed and the trial call fails
- **THEN** the breaker opens again for `CIRCUIT_BREAKER_OPEN_SECONDS`

#### Scenario: Client errors keep the breaker closed
- **WHEN** more than `CIRCUIT_BREAKER_FAILURE_THRESHOLD` calls in a row get `404`
- **THEN** the breaker stays closed
