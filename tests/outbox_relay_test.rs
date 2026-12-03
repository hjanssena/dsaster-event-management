//! Lifecycle messages reaching a real Kafka broker (`outbox-relay` and
//! `test-infrastructure` specs, ADR-009, ADR-011).

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use axum::http::StatusCode;
use sea_orm::{ConnectionTrait, DatabaseConnection, EntityTrait, QueryOrder, TransactionTrait};
use serde_json::{Value, json};
use uuid::Uuid;

use eventManagement_api::config::OutboxConfig;
use eventManagement_api::model::{event, outbox};
use eventManagement_api::repository::{PropagationRepository, RELAY_LOCK_ID};
use eventManagement_api::service::event_publisher::{
    Delivery, EventPublisher, KafkaPublisher, OutgoingMessage, PublishError,
};
use eventManagement_api::service::{outbox_relay, publish_job};

use common::auth::{ORGANIZER_ID, organizer_bearer};
use common::db::TestDb;
use common::fixtures::{days, insert, now, scheduled};
use common::kafka::{
    TEST_KAFKA_BROKERS, publisher, read, read_extra, read_messages, test_brokers_from, topic,
    unreachable_publisher,
};
use common::logs::capture_json;
use common::trace::{
    PARENT_SPAN_ID, TRACE_ID, TRACEPARENT, TraceParent, stored, stored_parent, with_trace,
};
use common::{json_request, send};

const LEAD_DAYS: u32 = 10;

/// `n` events published by the job, each with one `EventPublished` row, in order.
async fn published_rows(conn: &DatabaseConnection, n: i64) -> Vec<Uuid> {
    let now = now();
    let mut ids = Vec::new();
    for day in 1..=n {
        let event = insert(
            conn,
            event::Model {
                event_starts_at: Some(now + days(day + 20)),
                sale_starts_at: Some(now + days(day)),
                sale_ends_at: Some(now + days(day + 19)),
                ..scheduled(ORGANIZER_ID)
            },
        )
        .await;
        ids.push(event.id);
    }
    let repo = PropagationRepository::new(conn.clone());
    assert_eq!(
        publish_job::drain(&repo, LEAD_DAYS, 100).await.unwrap() as i64,
        n
    );
    ids
}

/// One event, published by the job and then edited twice through the API: three
/// rows, versions increasing.
async fn event_with_three_versions(conn: &DatabaseConnection) -> Uuid {
    let id = published_rows(conn, 1).await[0];
    let app = common::app(conn);
    for description in ["First edit", "Second edit"] {
        let (status, _) = send(
            &app,
            json_request(
                "PATCH",
                &format!("/api/v1/events/{id}"),
                Some(&organizer_bearer(ORGANIZER_ID)),
                None,
                &json!({"description": description}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
    }
    id
}

async fn all_rows(conn: &DatabaseConnection) -> Vec<outbox::Model> {
    outbox::Entity::find()
        .order_by_asc(outbox::Column::Id)
        .all(conn)
        .await
        .unwrap()
}

/// A message without headers.
fn message<'a>(key: &'a str, payload: &'a [u8]) -> OutgoingMessage<'a> {
    OutgoingMessage {
        key,
        payload,
        headers: Vec::new(),
    }
}

fn versions(messages: &[(String, Value)]) -> Vec<i64> {
    messages
        .iter()
        .map(|(_, value)| value["version"].as_i64().unwrap())
        .collect()
}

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
    let delivery = publisher(&topic)
        .publish(message(
            "event-1",
            br#"{"type":"EventPublished","version":1}"#,
        ))
        .await
        .unwrap();
    assert!(delivery.offset >= 0, "{delivery:?}");
    let messages = read(&topic, 1).await;
    assert_eq!(messages[0].0, "event-1");
    assert_eq!(messages[0].1["version"], 1);
}

#[tokio::test]
async fn each_test_reads_only_its_own_topic() {
    let (first, second) = (topic(), topic());
    let (pa, pb) = (publisher(&first), publisher(&second));
    let (a, b) = tokio::join!(
        pa.publish(message("a", br#"{"version":1}"#)),
        pb.publish(message("b", br#"{"version":2}"#))
    );
    a.unwrap();
    b.unwrap();
    assert_eq!(read(&first, 1).await[0].0, "a");
    assert_eq!(read(&second, 1).await[0].0, "b");
    assert_eq!(read_extra(&first, 1).await, 0);
}

// --- Messages on the topic -----------------------------------------------------------

#[tokio::test]
async fn published_event_reaches_the_topic_with_its_envelope() {
    let db = TestDb::new().await;
    let id = published_rows(&db.conn, 1).await[0];
    let topic = topic();
    let repo = PropagationRepository::new(db.conn.clone());

    let run = repo.relay_batch(100, &publisher(&topic)).await.unwrap();
    assert_eq!(
        (run.read, run.sent, run.failed, run.locked_out),
        (1, 1, false, false)
    );

    let messages = read(&topic, 1).await;
    let (key, value) = &messages[0];
    assert_eq!(key, &id.to_string());
    assert_eq!(value["type"], "EventPublished");
    assert_eq!(value["event_id"], id.to_string());
    assert!(value["occurred_at"].as_str().unwrap().ends_with('Z'));
    assert_eq!(value["event"]["id"], id.to_string());
    assert_eq!(value["version"], value["event"]["version"]);

    let rows = all_rows(&db.conn).await;
    assert!(rows[0].sent_at.is_some());
    assert_eq!(value, &rows[0].payload);
}

// --- Rows sent in order and marked after acknowledgement -------------------------------

#[tokio::test]
async fn versions_of_one_event_arrive_in_order_and_are_not_sent_twice() {
    let db = TestDb::new().await;
    let id = event_with_three_versions(&db.conn).await;
    let topic = topic();
    let repo = PropagationRepository::new(db.conn.clone());

    assert_eq!(
        repo.relay_batch(100, &publisher(&topic))
            .await
            .unwrap()
            .sent,
        3
    );
    assert_eq!(
        repo.relay_batch(100, &publisher(&topic))
            .await
            .unwrap()
            .read,
        0
    );

    let messages = read(&topic, 3).await;
    assert!(messages.iter().all(|(key, _)| key == &id.to_string()));
    let versions = versions(&messages);
    assert!(
        versions.windows(2).all(|pair| pair[0] < pair[1]),
        "{versions:?}"
    );
    assert_eq!(messages[0].1["type"], "EventPublished");
    assert_eq!(messages[2].1["type"], "EventUpdated");
    assert!(
        all_rows(&db.conn)
            .await
            .iter()
            .all(|row| row.sent_at.is_some())
    );
    assert_eq!(read_extra(&topic, 3).await, 0);
}

#[tokio::test]
async fn full_batches_are_sent_without_waiting_for_the_interval() {
    let db = TestDb::new().await;
    published_rows(&db.conn, 5).await;
    let topic = topic();
    let repo = PropagationRepository::new(db.conn.clone());

    let first = repo.relay_batch(2, &publisher(&topic)).await.unwrap();
    assert_eq!((first.read, first.sent), (2, 2));

    // With an hour between runs, the other 3 rows only go out because a full batch
    // starts the next run at once.
    let handle = outbox_relay::spawn(
        repo,
        Arc::new(publisher(&topic)),
        OutboxConfig {
            relay_interval: Duration::from_secs(3600),
            batch_size: 2,
            max_backoff: Duration::from_secs(3600),
        },
    );
    let messages = read(&topic, 5).await;
    handle.abort();
    let ids: Vec<i64> = all_rows(&db.conn).await.iter().map(|row| row.id).collect();
    assert_eq!(ids.len(), 5);
    assert_eq!(messages.len(), 5);
}

// --- One relay sends at a time ------------------------------------------------------------

#[tokio::test]
async fn relay_sends_nothing_while_another_instance_holds_the_lock() {
    let db = TestDb::new().await;
    published_rows(&db.conn, 2).await;
    let topic = topic();

    let other = db.conn.begin().await.unwrap();
    other
        .execute_unprepared(&format!("SELECT pg_advisory_xact_lock({RELAY_LOCK_ID})"))
        .await
        .unwrap();
    let run = PropagationRepository::new(db.conn.clone())
        .relay_batch(100, &publisher(&topic))
        .await
        .unwrap();
    other.rollback().await.unwrap();

    assert!(run.locked_out);
    assert_eq!((run.read, run.sent), (0, 0));
    assert!(
        all_rows(&db.conn)
            .await
            .iter()
            .all(|row| row.sent_at.is_none())
    );
}

#[tokio::test]
async fn two_relays_at_once_send_each_version_once_in_order() {
    let db = TestDb::new().await;
    event_with_three_versions(&db.conn).await;
    let topic = topic();
    let (a, b) = (
        PropagationRepository::new(db.conn.clone()),
        PropagationRepository::new(db.conn.clone()),
    );
    let (pa, pb) = (publisher(&topic), publisher(&topic));

    let (first, second) = tokio::join!(a.relay_batch(100, &pa), b.relay_batch(100, &pb));
    let (first, second) = (first.unwrap(), second.unwrap());
    assert_eq!(first.sent + second.sent, 3);

    let messages = read(&topic, 3).await;
    let versions = versions(&messages);
    assert!(
        versions.windows(2).all(|pair| pair[0] < pair[1]),
        "{versions:?}"
    );
    assert_eq!(read_extra(&topic, 3).await, 0);
}

// --- Failure stops the batch -------------------------------------------------------------

/// The real Kafka publisher, failing its `fail_on`-th send. Fault injection only:
/// a real broker cannot be made to reject one chosen message.
struct FailOn {
    inner: KafkaPublisher,
    fail_on: usize,
    calls: AtomicUsize,
}

#[async_trait]
impl EventPublisher for FailOn {
    fn topic(&self) -> &str {
        self.inner.topic()
    }

    async fn publish(&self, message: OutgoingMessage<'_>) -> Result<Delivery, PublishError> {
        let call = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
        if call == self.fail_on {
            return Err(PublishError {
                code: "Injected".to_string(),
                message: "injected failure".to_string(),
            });
        }
        self.inner.publish(message).await
    }
}

#[tokio::test]
async fn failure_stops_the_batch_and_keeps_later_rows_unsent() {
    let db = TestDb::new().await;
    published_rows(&db.conn, 5).await;
    let topic = topic();
    let failing = FailOn {
        inner: publisher(&topic),
        fail_on: 3,
        calls: AtomicUsize::new(0),
    };

    let run = PropagationRepository::new(db.conn.clone())
        .relay_batch(100, &failing)
        .await
        .unwrap();
    assert_eq!((run.read, run.sent, run.failed), (5, 2, true));
    assert_eq!(
        failing.calls.load(Ordering::SeqCst),
        3,
        "rows 4 and 5 were not tried"
    );

    let rows = all_rows(&db.conn).await;
    assert!(rows[..2].iter().all(|row| row.sent_at.is_some()));
    assert!(rows[2..].iter().all(|row| row.sent_at.is_none()));
    assert_eq!(read(&topic, 2).await.len(), 2);
    assert_eq!(read_extra(&topic, 2).await, 0);
}

// --- Kafka outages do not stop organizers -------------------------------------------------

#[tokio::test]
async fn edits_during_an_outage_are_delivered_in_order_when_kafka_returns() {
    let db = TestDb::new().await;
    let id = event_with_three_versions(&db.conn).await;
    let topic = topic();
    let repo = PropagationRepository::new(db.conn.clone());

    let down = repo
        .relay_batch(100, &unreachable_publisher(&topic))
        .await
        .unwrap();
    assert!(down.failed);
    assert_eq!(down.sent, 0);
    assert!(
        all_rows(&db.conn)
            .await
            .iter()
            .all(|row| row.sent_at.is_none())
    );

    let back = repo.relay_batch(100, &publisher(&topic)).await.unwrap();
    assert_eq!(back.sent, 3);
    let messages = read(&topic, 3).await;
    assert!(messages.iter().all(|(key, _)| key == &id.to_string()));
    let versions = versions(&messages);
    assert!(
        versions.windows(2).all(|pair| pair[0] < pair[1]),
        "{versions:?}"
    );
}

// --- Outbox rows keep the trace context of their writer (observability-traces) ----

/// `PATCH` of event `id` with these trace headers; returns the status.
async fn traced_edit(
    conn: &DatabaseConnection,
    id: Uuid,
    traceparent: &str,
    tracestate: Option<&str>,
) -> StatusCode {
    let request = json_request(
        "PATCH",
        &format!("/api/v1/events/{id}"),
        Some(&organizer_bearer(ORGANIZER_ID)),
        None,
        &json!({"description": "Traced edit"}),
    );
    send(
        &common::app(conn),
        with_trace(request, traceparent, tracestate),
    )
    .await
    .0
}

#[tokio::test]
async fn edit_stores_the_requests_trace_context_in_its_row() {
    let db = TestDb::new().await;
    let id = published_rows(&db.conn, 1).await[0];

    let capture = capture_json("info");
    assert_eq!(
        traced_edit(&db.conn, id, TRACEPARENT, None).await,
        StatusCode::OK
    );

    let completed = capture.logs.one("request completed");
    let rows = all_rows(&db.conn).await;
    let parent = stored_parent(rows.last().unwrap());
    assert_eq!(parent.trace_id, TRACE_ID);
    assert_eq!(completed["span_id"], parent.span_id.as_str());
    assert_eq!(parent.flags, "01");
}

#[tokio::test]
async fn row_written_outside_a_trace_has_no_trace_context() {
    let db = TestDb::new().await;
    published_rows(&db.conn, 1).await;

    let rows = all_rows(&db.conn).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(stored(&rows[0]), None);
}

// --- Kafka messages carry the row's trace context (observability-traces) -----------

/// A published event edited once with these trace headers, its edit row, and the
/// relay run that sends both rows. Returns the edit row and the edit's message.
async fn traced_edit_sent(
    db: &TestDb,
    traceparent: &str,
    tracestate: Option<&str>,
) -> (outbox::Model, common::kafka::ReadMessage) {
    let id = published_rows(&db.conn, 1).await[0];
    assert_eq!(
        traced_edit(&db.conn, id, traceparent, tracestate).await,
        StatusCode::OK
    );
    let topic = topic();
    let run = PropagationRepository::new(db.conn.clone())
        .relay_batch(100, &publisher(&topic))
        .await
        .unwrap();
    assert_eq!(run.sent, 2);
    let edit = all_rows(&db.conn).await.pop().unwrap();
    let message = read_messages(&topic, 2).await.pop().unwrap();
    (edit, message)
}

#[tokio::test]
async fn message_carries_the_edits_trace_and_the_same_key_and_value() {
    let db = TestDb::new().await;
    let _capture = capture_json("info");

    let (edit, message) = traced_edit_sent(&db, TRACEPARENT, None).await;

    let header = TraceParent::parse(&message.headers["traceparent"]);
    assert_eq!(header.trace_id, TRACE_ID);
    assert_eq!(header.flags, "01");
    assert_ne!(header.span_id, PARENT_SPAN_ID);
    assert_ne!(header.span_id, stored_parent(&edit).span_id);
    assert!(!message.headers.contains_key("tracestate"), "{message:?}");
    assert_eq!(message.key, edit.event_id.to_string());
    assert_eq!(message.value, edit.payload);
    assert!(message.value.get("traceparent").is_none());
}

#[tokio::test]
async fn message_keeps_an_unsampled_callers_decision() {
    let db = TestDb::new().await;
    let _capture = capture_json("info");
    let unsampled = format!("00-{TRACE_ID}-{PARENT_SPAN_ID}-00");

    let (_, message) = traced_edit_sent(&db, &unsampled, None).await;

    let header = TraceParent::parse(&message.headers["traceparent"]);
    assert_eq!(header.trace_id, TRACE_ID);
    assert_eq!(header.flags, "00");
}

#[tokio::test]
async fn message_carries_the_trace_state() {
    let db = TestDb::new().await;
    let _capture = capture_json("info");

    let (_, message) = traced_edit_sent(&db, TRACEPARENT, Some("vendor=value")).await;

    assert_eq!(message.headers["tracestate"], "vendor=value");
}

#[tokio::test]
async fn row_without_trace_context_is_sent_without_headers() {
    let db = TestDb::new().await;
    let id = published_rows(&db.conn, 1).await[0];
    let topic = topic();

    // Tracing is on while the relay sends, but the row has no stored context.
    let _capture = capture_json("info");
    PropagationRepository::new(db.conn.clone())
        .relay_batch(100, &publisher(&topic))
        .await
        .unwrap();

    let message = read_messages(&topic, 1).await.pop().unwrap();
    assert_eq!(message.key, id.to_string());
    assert!(message.headers.is_empty(), "{:?}", message.headers);
}

#[tokio::test]
async fn edit_during_an_outage_is_sent_later_with_the_requests_trace() {
    let db = TestDb::new().await;
    let _capture = capture_json("info");
    let id = published_rows(&db.conn, 1).await[0];
    assert_eq!(
        traced_edit(&db.conn, id, TRACEPARENT, None).await,
        StatusCode::OK
    );
    let topic = topic();
    let repo = PropagationRepository::new(db.conn.clone());

    let down = repo
        .relay_batch(100, &unreachable_publisher(&topic))
        .await
        .unwrap();
    assert!(down.failed);
    let back = repo.relay_batch(100, &publisher(&topic)).await.unwrap();
    assert_eq!(back.sent, 2);

    let message = read_messages(&topic, 2).await.pop().unwrap();
    assert_eq!(
        TraceParent::parse(&message.headers["traceparent"]).trace_id,
        TRACE_ID
    );
}
