# Event update specification delta

## REMOVED Requirements

### Requirement: Authenticate and authorize owning organizer
**Reason**: The legacy `PATCH /api/v1/events/{id}` is removed with the initial schema it wrote to.
**Migration**: #196 adds the contract's `PATCH /api/v1/events/{id}`. Its role and ownership rules are already in the `authentication` capability.

### Requirement: Validate partial update payload and protect server-owned fields
**Reason**: The legacy request shape (`date`, `schedule_id`, `venue_id`) no longer exists in the target data model.
**Migration**: #196 specifies the contract's editable fields, field limits and server-owned field rejection.

### Requirement: Target event schedule explicitly
**Reason**: Schedules are flattened onto `events` (`event_starts_at`); there is no schedule to target.
**Migration**: Edit `event_starts_at` with the contract's `PATCH` (#196).

### Requirement: Persist event and schedule changes atomically
**Reason**: There are no schedule rows to update with the event.
**Migration**: #196 makes every edit one conditional `UPDATE events` with the version increment (ADR-002, ADR-004).
