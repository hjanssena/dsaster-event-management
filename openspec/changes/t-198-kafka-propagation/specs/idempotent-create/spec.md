# Idempotent create specification delta

## ADDED Requirements

### Requirement: Expired keys are purged
The publish job SHALL delete `Idempotency-Key` records older than `IDEMPOTENCY_KEY_TTL_HOURS` on every run, and SHALL keep younger ones.

#### Scenario: Purge on a run
- **WHEN** the job runs with one key record 25 hours old and one 1 hour old, with `IDEMPOTENCY_KEY_TTL_HOURS` 24
- **THEN** the 25-hour-old record is gone and the 1-hour-old one remains
