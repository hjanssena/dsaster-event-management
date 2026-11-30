# Event reads specification delta

## REMOVED Requirements

### Requirement: Event authoring endpoints absent
**Reason**: The contract's `POST /api/v1/events` and `PATCH /api/v1/events/{id}` now exist.
**Migration**: See the `event-authoring` capability.
