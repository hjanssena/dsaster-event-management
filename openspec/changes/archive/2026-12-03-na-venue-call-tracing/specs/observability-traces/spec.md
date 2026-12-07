# Observability traces specification delta

## ADDED Requirements

### Requirement: Each Venue Service attempt runs in a client span
Every attempt to call Venue Service, retries included, SHALL run in its own span of kind client, a child of the request's span. It SHALL be named `GET <URL template>`, where the template is `/venues/{id}` or `/venues/{id}/map`. It SHALL have:
- `http.request.method`, `url.template`, `server.address`, `server.port` and `peer.service` `venue-service`
- `http.request.resend_count` on a retry (1 for the second attempt)
- `http.response.status_code` when Venue Service answered
- `error.type` when the attempt got no usable answer, with the values of the `error` field of `venue call finished`

The span SHALL have an error status when the attempt is retried or fails, and no error status when it succeeds or Venue Service gives a final answer (such as `404`). It SHALL NOT contain the token, the query string or any body.

#### Scenario: Venue save
- **WHEN** an organizer saves a venue with `traceparent` trace id `4bf92f3577b34da6a3ce929d0e0e4736`, and Venue Service answers the venue and its map with `200`
- **THEN** two client spans of that trace are exported, `GET /venues/{id}` and `GET /venues/{id}/map`, both children of the request's span, with `peer.service` `venue-service`, `http.response.status_code` 200 and no error status

#### Scenario: Retried attempt
- **WHEN** Venue Service answers the venue request with `503` and then with `200`
- **THEN** two `GET /venues/{id}` spans are exported: the first with `http.response.status_code` 503 and an error status, the second with `http.request.resend_count` 1 and no error status

#### Scenario: No answer
- **WHEN** nothing listens at `VENUE_SERVICE_URL` and an organizer saves a venue
- **THEN** each attempt's span has `error.type` `connection`, no `http.response.status_code`, and an error status

#### Scenario: Final answer
- **WHEN** Venue Service answers the venue request with `404`
- **THEN** that attempt's span has `http.response.status_code` 404 and no error status

### Requirement: Venue Service requests carry the attempt's trace context
Each request to Venue Service SHALL carry a W3C `traceparent` with the request's trace id, the span id of its attempt span and the request's sampling decision, and SHALL carry `tracestate` when the trace has one.

#### Scenario: Venue save with traceparent
- **WHEN** an organizer saves a venue with `traceparent` trace id `4bf92f3577b34da6a3ce929d0e0e4736`
- **THEN** both requests Venue Service receives carry that trace id, each with the span id of its own attempt (the `span_id` of that attempt's log lines)

#### Scenario: Retry
- **WHEN** Venue Service answers the venue request with `503` and then with `200`
- **THEN** the two requests carry the same trace id and different span ids

#### Scenario: Caller did not sample
- **WHEN** the save request's `traceparent` has trace flags `00`
- **THEN** the requests to Venue Service carry the caller's trace id with trace flags `00`

#### Scenario: Trace state
- **WHEN** the save request carries `tracestate: vendor=value` with its `traceparent`
- **THEN** the requests to Venue Service carry `tracestate: vendor=value`
