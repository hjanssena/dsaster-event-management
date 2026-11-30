# Venue Service responses

Recorded shapes of the two Venue Service reads Event Service makes, served by
`tests/common/venue_stub.rs`. The stub replaces the `id`/`venueId` and version
fields per test.

- `venue.json`: `GET /venues/{id}`, from the example in Venue Service's
  `docs/api.md` (`venues` `88c214b`).
- `map-v1.json`: `GET /venues/{id}/map?version=1`, a `MapVersion`
  (`docs/map-format.md` §4.1) wrapping Venue Service's own test map
  `tests/fixtures/maps/valid-v1.json` (`venues` `88c214b`, MIT License,
  Copyright (c) 2026 Hector_Barrera). Zones: `z-floor` "Floor", `z-balcony`
  "Balcony", `z-box` "Box L".
