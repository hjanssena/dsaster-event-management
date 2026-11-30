# Test infrastructure specification delta

## ADDED Requirements

### Requirement: Tests run against real Kafka
Tests that send to Kafka SHALL use a real broker named by `TEST_KAFKA_BROKERS`, each on a topic of its own. When the variable is missing, they SHALL fail with a message that says how to start Kafka and set it.

#### Scenario: Missing Kafka variable
- **WHEN** the Kafka tests run without `TEST_KAFKA_BROKERS`
- **THEN** they fail with a message naming `TEST_KAFKA_BROKERS` and `docker compose up -d kafka`

#### Scenario: Topic per test
- **WHEN** two Kafka tests run at the same time
- **THEN** each reads only the messages it sent
