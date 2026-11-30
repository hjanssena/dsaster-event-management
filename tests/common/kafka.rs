//! A real Kafka broker for tests (ADR-011): one topic per test, a publisher on it,
//! and a consumer that reads back what was sent.

use std::time::Duration;

use rdkafka::ClientConfig;
use rdkafka::Message;
use rdkafka::consumer::{Consumer, StreamConsumer};
use uuid::Uuid;

use eventManagement_api::config::KafkaConfig;
use eventManagement_api::service::event_publisher::KafkaPublisher;

/// Environment variable naming the Kafka broker for tests.
pub const TEST_KAFKA_BROKERS: &str = "TEST_KAFKA_BROKERS";

/// Reads the brokers from a variable lookup, or explains how to provide them.
pub fn test_brokers_from(lookup: impl Fn(&str) -> Option<String>) -> Result<String, String> {
    match lookup(TEST_KAFKA_BROKERS) {
        Some(brokers) if !brokers.trim().is_empty() => Ok(brokers),
        _ => Err(format!(
            "{TEST_KAFKA_BROKERS} is not set. The relay tests need a Kafka broker (ADR-011): run \
             `docker compose up -d kafka` and set {TEST_KAFKA_BROKERS}, for example \
             {TEST_KAFKA_BROKERS}=localhost:9092"
        )),
    }
}

/// The brokers from the environment (and `.env`), or a panic with instructions.
pub fn test_brokers() -> String {
    dotenvy::dotenv().ok();
    test_brokers_from(|name| std::env::var(name).ok()).unwrap_or_else(|message| panic!("{message}"))
}

/// A topic of this test's own. The broker creates it on first use.
pub fn topic() -> String {
    format!("events.lifecycle.test-{}", Uuid::new_v4().simple())
}

/// Producer settings for `topic` on the test broker, with a short message timeout.
pub fn kafka_config(topic: &str, brokers: &str, message_timeout: Duration) -> KafkaConfig {
    KafkaConfig {
        brokers: brokers.to_string(),
        events_topic: topic.to_string(),
        message_timeout,
    }
}

/// A publisher on `topic` on the test broker.
pub fn publisher(topic: &str) -> KafkaPublisher {
    KafkaPublisher::new(&kafka_config(
        topic,
        &test_brokers(),
        Duration::from_secs(10),
    ))
    .unwrap()
}

/// A publisher to a broker that does not exist, as during a Kafka outage.
pub fn unreachable_publisher(topic: &str) -> KafkaPublisher {
    KafkaPublisher::new(&kafka_config(topic, "127.0.0.1:9", Duration::from_secs(1))).unwrap()
}

/// Reads `count` messages from the start of `topic`, as (key, JSON value), in the
/// order of the partition. Fails after 15 seconds.
pub async fn read(topic: &str, count: usize) -> Vec<(String, serde_json::Value)> {
    let consumer: StreamConsumer = ClientConfig::new()
        .set("bootstrap.servers", test_brokers())
        .set("group.id", format!("test-{}", Uuid::new_v4().simple()))
        .set("auto.offset.reset", "earliest")
        .set("enable.auto.commit", "false")
        .create()
        .expect("creating the test consumer");
    consumer
        .subscribe(&[topic])
        .expect("subscribing to the test topic");

    let mut messages = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while messages.len() < count {
        let message = tokio::time::timeout_at(deadline, consumer.recv())
            .await
            .unwrap_or_else(|_| panic!("read {} of {count} messages from {topic}", messages.len()))
            .expect("reading from the test topic");
        let key = String::from_utf8(message.key().unwrap_or_default().to_vec()).unwrap();
        let value = serde_json::from_slice(message.payload().unwrap_or_default()).unwrap();
        messages.push((key, value));
    }
    messages
}

/// Waits a little and returns the messages on `topic` beyond `expected`, to check
/// that nothing more was sent.
pub async fn read_extra(topic: &str, expected: usize) -> usize {
    let consumer: StreamConsumer = ClientConfig::new()
        .set("bootstrap.servers", test_brokers())
        .set("group.id", format!("test-{}", Uuid::new_v4().simple()))
        .set("auto.offset.reset", "earliest")
        .create()
        .expect("creating the test consumer");
    consumer
        .subscribe(&[topic])
        .expect("subscribing to the test topic");
    let mut seen: usize = 0;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while let Ok(Ok(_)) = tokio::time::timeout_at(deadline, consumer.recv()).await {
        seen += 1;
    }
    seen.saturating_sub(expected)
}
