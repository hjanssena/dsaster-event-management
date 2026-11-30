# Validation: T-198 publish job, outbox relay and Kafka

Run on 2026-11-30 on branch `feat_T-198_kafka_propagation`. PostgreSQL 15 ran in a local container (`TEST_DATABASE_URL=postgres://usuario:password@localhost:55433/postgres`) and Kafka in `apache/kafka:3.9.0` with `docker-compose.yml`'s `kafka` environment (`TEST_KAFKA_BROKERS=localhost:9092`).

| Check | Result |
|---|---|
| `cargo fmt --all -- --check` | Pass |
| `cargo lint` | Pass, no warnings |
| `cargo test` | 263 passed in each of the last 7 full runs. New tests:<br>- 6 in `publish_job_test.rs`<br>- 10 in `outbox_relay_test.rs`<br>- 2 unit tests: `Backoff` and producer settings |
| `openspec validate t-198-kafka-propagation --strict` | Valid |
| `openapi.yml` | Unchanged (no API change) |
| Changed files against proposal.md (Impact) | Match, plus `tests/venue_pricing_test.rs` (see "Test fix" below) |
| New packages in `Cargo.lock` | `rdkafka` 0.40.0 and `rdkafka-sys` 4.11.1 (librdkafka 2.16.0, vendored), with their build and support crates `cmake`, `libz-sys`, `num_enum` and `num_enum_derive` |
| `docker build .` (Podman) | Pass: the release build with the vendored librdkafka took 1m 03s, and the image is 117 MB. The image's binary starts and refuses to run without `DATABASE_URL` and `JWT_SECRET`, as expected, so nothing is missing at run time. |
| `docker-compose.yml` `kafka` service | Its environment, started with `podman run --network pasta`, became healthy in about 4 s. The relay tests pass against it, and auto-created topics get 3 partitions. `podman-compose up` itself couldn't run here: this machine's Podman config still selects `slirp4netns`, which Podman 6 refuses. That's the same local limitation as for `event-db`, not a problem with the compose file. The in-network `kafka:29092` listener was not exercised. |
| Live service (Postgres, local Kafka, `KAFKA_EVENTS_TOPIC=events.lifecycle.live-…`, `dev_token` token) | Create with artist and show start: `201`. Then a venue and one priced zone were written with SQL, since Venue Service isn't running. Sales window starting in 3 days: `200`. Schedule: `200`, `Scheduled`, published at once, version 3.<br>Within 3 s, the outbox row `EventPublished` v3 had `sent_at`, and `kafka-console-consumer.sh` read one message keyed by the event id: `EventPublished`, v3, `Scheduled`, with zone `z-floor` priced 65000. |

## Test fix

`venue_pricing_test::first_venue_snapshots_the_map` (from T-197) failed in 2 of 10 full runs. It sent one organizer token and then signed a second one to compare against what Venue Service received. Tokens carry `iat` and `exp` in whole seconds, so when a second boundary fell between the two signings, the strings differed. The test now compares with the exact token it sent. Production code was not affected. Fixed in `cea9937`, after which 7 full runs were clean.

## Commit order

Task 3.1's commit (`18b2bb6`) was made right after a full run that had this failure, because the command that ran the tests didn't stop on failure. The test fix followed in its own commit (`cea9937`).
