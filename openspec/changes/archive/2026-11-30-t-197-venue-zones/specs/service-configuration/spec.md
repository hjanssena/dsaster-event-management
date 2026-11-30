# Service configuration specification delta

## MODIFIED Requirements

### Requirement: Venue Service calls use the configured timeout
Each attempt of a call to Venue Service SHALL be limited to `VENUE_SERVICE_TIMEOUT_MS`, and to the time left before the incoming request's deadline when that is shorter.

#### Scenario: Venue Service slower than the timeout
- **WHEN** Venue Service takes longer than `VENUE_SERVICE_TIMEOUT_MS` to answer
- **THEN** Event Service stops waiting for that call after `VENUE_SERVICE_TIMEOUT_MS`
