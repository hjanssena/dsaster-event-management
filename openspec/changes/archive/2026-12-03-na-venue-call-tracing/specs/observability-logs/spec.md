# Observability logs specification delta

## ADDED Requirements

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
