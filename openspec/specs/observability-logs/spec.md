# observability-logs Specification

## Purpose

Define what Event Service writes to stdout, where the platform ships it to Loki: the line format, which lines a level lets through, what each request logs, and what must never be logged (epic #56, ADR-012).

## Requirements

### Requirement: JSON lines by default
With `LOG_FORMAT` unset or `json`, Event Service SHALL write each log record to stdout as one JSON object on one line. The object SHALL have `timestamp` (RFC 3339 in UTC), `level`, `target` and `message`, and SHALL hold the record's fields as top-level keys.

#### Scenario: A record with fields
- **WHEN** Event Service logs a `WARN` record with message `Venue Service answered 503` and a field `attempt` of 2
- **THEN** stdout gets one line that parses as a JSON object with `level` `WARN`, that `message`, `attempt` 2, a `target`, and a `timestamp` in RFC 3339 that ends in `Z`

#### Scenario: Message with quotes and line breaks
- **WHEN** a record's message contains a double quote and a line break
- **THEN** it is still written as exactly one line that parses as JSON and holds the original message

### Requirement: Readable text for local runs
With `LOG_FORMAT=text`, Event Service SHALL write each record as one human-readable line, not JSON, with the level, the target and the message.

#### Scenario: Text format
- **WHEN** Event Service runs with `LOG_FORMAT=text` and logs a record
- **THEN** stdout gets a line that does not parse as JSON and contains the record's level and message

### Requirement: Log format is validated
`LOG_FORMAT` SHALL be `json` or `text`, without regard to case. Any other value SHALL stop the start, naming `LOG_FORMAT` in the same message as every other invalid variable.

#### Scenario: Unknown format
- **WHEN** Event Service starts with `LOG_FORMAT=xml`
- **THEN** it refuses to start and names `LOG_FORMAT`

### Requirement: Log level filter
`LOG_LEVEL` SHALL be a `tracing` filter directive, in the syntax `RUST_LOG` uses (for example `info` or `warn,eventManagement_api=debug`). Its default SHALL be `info`. Records below the level that applies to their target SHALL NOT be written. `RUST_LOG` SHALL have no effect.

#### Scenario: Default level
- **WHEN** Event Service runs without `LOG_LEVEL` and code logs one `DEBUG` and one `INFO` record
- **THEN** only the `INFO` record is written

#### Scenario: Level per target
- **WHEN** `LOG_LEVEL` is `warn,eventManagement_api=debug`
- **THEN** a `DEBUG` record from Event Service is written, and an `INFO` record from another target is not

#### Scenario: RUST_LOG ignored
- **WHEN** Event Service runs with `RUST_LOG=trace` and without `LOG_LEVEL`
- **THEN** `DEBUG` records are not written

### Requirement: Log level is validated
A `LOG_LEVEL` that is empty or is not a valid filter directive SHALL stop the start, naming `LOG_LEVEL` in the same message as every other invalid variable.

#### Scenario: Unknown level for a target
- **WHEN** Event Service starts with `LOG_LEVEL=info,sqlx=loud`
- **THEN** it refuses to start and names `LOG_LEVEL`

#### Scenario: Malformed directive
- **WHEN** Event Service starts with `LOG_LEVEL=[`
- **THEN** it refuses to start and names `LOG_LEVEL`

#### Scenario: Empty level
- **WHEN** Event Service starts with `LOG_LEVEL` set to an empty string
- **THEN** it refuses to start and names `LOG_LEVEL`

#### Scenario: Several invalid variables
- **WHEN** Event Service starts with `LOG_FORMAT=xml` and `LOG_LEVEL=info,sqlx=loud`
- **THEN** the refusal message names both variables

### Requirement: Every request is logged when received and when completed
Each HTTP request SHALL write `request received`, with the method and the route template, and then `request completed`, with the status and `duration_ms`. A request that matched no route SHALL be logged without a route. The raw path and query string SHALL NOT be logged.

#### Scenario: Event read
- **WHEN** a client sends `GET /api/v1/events/{id}` and gets `200`
- **THEN** a `request received` line has method `GET` and route `/api/v1/events/:id`, and a later `request completed` line has status 200 and a `duration_ms` of 0 or more

#### Scenario: Unknown route
- **WHEN** a client sends `GET /nope`
- **THEN** both lines are written without a route, and `request completed` has status 404

### Requirement: Completed requests are logged by outcome
`request completed` SHALL be written at `INFO` for a status below 500 and at `ERROR` for a `5xx`, including a request cut at `HTTP_REQUEST_TIMEOUT_MS`. `request received` SHALL be written at `INFO`.

#### Scenario: Client error
- **WHEN** a request ends in `404`
- **THEN** `request completed` is written at `INFO`

#### Scenario: Request cut at the timeout
- **WHEN** a request is cut at `HTTP_REQUEST_TIMEOUT_MS`
- **THEN** `request completed` is written at `ERROR` with status 503

### Requirement: Health checks are logged at DEBUG
Both request lines for `/health` SHALL be written at `DEBUG`, so the platform's health checks write nothing at the default level.

#### Scenario: Health check at the default level
- **WHEN** a client sends `GET /health` at the default level
- **THEN** nothing is written

#### Scenario: Health check at DEBUG
- **WHEN** `LOG_LEVEL` is `debug` and a client sends `GET /health`
- **THEN** `request received` and `request completed` are written at `DEBUG`

### Requirement: Secrets are never logged
No log line SHALL contain the `Authorization` header, a token, the value of `JWT_SECRET`, or a request or response body, at any level.

#### Scenario: Authenticated request at the most detailed level
- **WHEN** `LOG_LEVEL` is `trace` and an organizer creates an event with a bearer token
- **THEN** no line contains the token, the `JWT_SECRET` value or the event's name from the body

### Requirement: Every Venue Service attempt is logged when started and when finished
Each attempt to call Venue Service SHALL write, inside its attempt span, `venue call started` with `attempt` (1 for the first), `url_template` and `venue_id`, and then `venue call finished` with the same three fields, `duration_ms`, `outcome`, `status` when Venue Service answered, and `error` when the attempt got no usable answer: `timeout`, `connection` or `request` when Venue Service did not answer, `timeout` or `invalid_body` when its body could not be read.
- `outcome` is `success`, `rejected` (a final answer that is not Venue Service's fault, such as `404`), `transient` (retried, or would have been with attempts left) or `failure` (a fault not worth retrying, such as `500` or an unreadable body).
- `started` is at `INFO`. `finished` is at `INFO` for `success` and `rejected`, and at `WARN` for `transient` and `failure`.

Neither line SHALL contain the token, the full URL, a header or a body.

#### Scenario: Successful venue save
- **WHEN** an organizer saves a venue and Venue Service answers both requests with `200`
- **THEN** there are two `venue call started` and two `venue call finished` lines at `INFO`, with `attempt` 1, `outcome` `success`, `status` 200, the `venue_id` and the templates `/venues/{id}` and `/venues/{id}/map`

#### Scenario: Retry after 503
- **WHEN** Venue Service answers the venue request with `503` and then with `200`
- **THEN** the venue request has two `started` and two `finished` lines: the first `finished` at `WARN` with `attempt` 1, `outcome` `transient` and `status` 503, the second at `INFO` with `attempt` 2 and `outcome` `success`

#### Scenario: No answer
- **WHEN** nothing listens at `VENUE_SERVICE_URL`
- **THEN** each `finished` line is at `WARN` with `outcome` `transient`, `error` `connection` and no `status`

#### Scenario: Final answer
- **WHEN** Venue Service answers the venue request with `404`
- **THEN** its `finished` line is at `INFO` with `outcome` `rejected` and `status` 404

#### Scenario: Server error
- **WHEN** Venue Service answers the venue request with `500`
- **THEN** its `finished` line is at `WARN` with `outcome` `failure` and `status` 500, and the attempt is not retried

#### Scenario: Token never logged
- **WHEN** `LOG_LEVEL` is `trace` and an organizer saves a venue with a bearer token, and Venue Service answers `503` once
- **THEN** no line contains the token

### Requirement: Every Kafka send is logged when started and when finished
The relay SHALL write, inside each row's producer span, `kafka send started` with `topic`, `key`, `outbox_id`, `type` and `version`, and then `kafka send finished` with the same fields, `outcome` and `duration_ms`.
- `outcome` is `acked` or `failed`.
- An `acked` line also has `partition` and `offset` and is at `INFO`.
- A `failed` line also has `error` and is at `WARN`.
- `started` is at `INFO`.

Neither line SHALL contain the payload.

#### Scenario: Edit then relay
- **WHEN** an organizer edits a published event with trace id `4bf92f3577b34da6a3ce929d0e0e4736` and the relay sends the row
- **THEN** there is one `kafka send started` and one `kafka send finished` line for the row, both with `trace_id` `4bf92f3577b34da6a3ce929d0e0e4736`, and the `finished` line is at `INFO` with `outcome` `acked`, a `partition` and an `offset`

#### Scenario: Unreachable broker
- **WHEN** the relay sends a row while Kafka cannot be reached
- **THEN** its `kafka send finished` line is at `WARN` with `outcome` `failed`, an `error` and no `offset`

#### Scenario: Payload never logged
- **WHEN** `LOG_LEVEL` is `trace` and the relay sends a row for an event named with a unique marker
- **THEN** no line contains that name
