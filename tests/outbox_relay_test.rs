//! Lifecycle messages reaching a real Kafka broker (`outbox-relay` and
//! `test-infrastructure` specs, ADR-009, ADR-011).

mod common;

use eventManagement_api::service::event_publisher::EventPublisher;

use common::kafka::{TEST_KAFKA_BROKERS, publisher, read, test_brokers_from, topic};

// --- Test broker ------------------------------------------------------------------

#[test]
fn missing_kafka_variable_explains_how_to_start_kafka() {
    let message = test_brokers_from(|_| None).unwrap_err();
    assert!(message.contains(TEST_KAFKA_BROKERS), "{message}");
    assert!(message.contains("docker compose up -d kafka"), "{message}");
}

#[tokio::test]
async fn publisher_delivers_a_keyed_message() {
    let topic = topic();
    publisher(&topic)
        .publish("event-1", br#"{"type":"EventPublished","version":1}"#)
        .await
        .unwrap();
    let messages = read(&topic, 1).await;
    assert_eq!(messages[0].0, "event-1");
    assert_eq!(messages[0].1["version"], 1);
}
