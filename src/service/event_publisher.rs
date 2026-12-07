//! Sending lifecycle messages to Kafka (C6, ADR-004, ADR-008). The outbox relay
//! is the only caller.

use async_trait::async_trait;
use rdkafka::ClientConfig;
use rdkafka::message::{Header, OwnedHeaders};
use rdkafka::producer::{FutureProducer, FutureRecord};
use rdkafka::util::Timeout;

use crate::config::KafkaConfig;

/// One message to send.
#[derive(Debug, Clone)]
pub struct OutgoingMessage<'a> {
    /// The event id.
    pub key: &'a str,
    /// The message envelope as JSON.
    pub payload: &'a [u8],
    /// Kafka headers: the trace context (`traceparent`, `tracestate`), or none.
    pub headers: Vec<(String, String)>,
}

/// Where the broker stored an acknowledged message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Delivery {
    pub partition: i32,
    pub offset: i64,
}

/// A message the broker did not acknowledge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublishError {
    /// The Kafka error code, such as `MessageTimedOut`: the span's `error.type`.
    pub code: String,
    pub message: String,
}

/// Sends one message and waits for the broker to acknowledge it.
#[async_trait]
pub trait EventPublisher: Send + Sync {
    /// The topic every message goes to.
    fn topic(&self) -> &str;

    /// An error means the message was not acknowledged within the message timeout.
    async fn publish(&self, message: OutgoingMessage<'_>) -> Result<Delivery, PublishError>;
}

/// An idempotent Kafka producer for `KAFKA_EVENTS_TOPIC`.
pub struct KafkaPublisher {
    producer: FutureProducer,
    topic: String,
}

impl KafkaPublisher {
    /// The producer settings: idempotent, `acks=all`, and each message limited to
    /// `KAFKA_MESSAGE_TIMEOUT_MS`, retries included (ADR-008).
    pub fn client_config(kafka: &KafkaConfig) -> ClientConfig {
        let mut config = ClientConfig::new();
        config
            .set("bootstrap.servers", &kafka.brokers)
            .set("enable.idempotence", "true")
            .set("acks", "all")
            .set(
                "message.timeout.ms",
                kafka.message_timeout.as_millis().to_string(),
            );
        config
    }

    /// Creates the producer. It does not contact the broker, so this succeeds while
    /// Kafka is down.
    pub fn new(kafka: &KafkaConfig) -> Result<Self, String> {
        let producer: FutureProducer = Self::client_config(kafka)
            .create()
            .map_err(|err| format!("cannot create the Kafka producer: {err}"))?;
        Ok(Self {
            producer,
            topic: kafka.events_topic.clone(),
        })
    }
}

#[async_trait]
impl EventPublisher for KafkaPublisher {
    fn topic(&self) -> &str {
        &self.topic
    }

    async fn publish(&self, message: OutgoingMessage<'_>) -> Result<Delivery, PublishError> {
        let mut record = FutureRecord::to(&self.topic)
            .key(message.key)
            .payload(message.payload);
        if !message.headers.is_empty() {
            let headers =
                message
                    .headers
                    .iter()
                    .fold(OwnedHeaders::new(), |headers, (key, value)| {
                        headers.insert(Header {
                            key,
                            value: Some(value.as_str()),
                        })
                    });
            record = record.headers(headers);
        }
        // librdkafka retries until message.timeout.ms and then reports failure.
        self.producer
            .send(record, Timeout::Never)
            .await
            .map(|delivery| Delivery {
                partition: delivery.partition,
                offset: delivery.offset,
            })
            .map_err(|(err, _)| PublishError {
                code: err
                    .rdkafka_error_code()
                    .map_or_else(|| "KafkaError".to_string(), |code| format!("{code:?}")),
                message: format!("Kafka did not acknowledge the message: {err}"),
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn producer_is_idempotent_with_acks_all_and_the_configured_timeout() {
        let config = KafkaPublisher::client_config(&KafkaConfig {
            brokers: "broker-1:9092,broker-2:9092".to_string(),
            events_topic: "events.lifecycle".to_string(),
            message_timeout: Duration::from_millis(30_000),
        });
        assert_eq!(config.get("enable.idempotence"), Some("true"));
        assert_eq!(config.get("acks"), Some("all"));
        assert_eq!(config.get("message.timeout.ms"), Some("30000"));
        assert_eq!(
            config.get("bootstrap.servers"),
            Some("broker-1:9092,broker-2:9092")
        );
    }
}
