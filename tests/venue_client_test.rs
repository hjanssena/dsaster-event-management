//! The Venue Service client against a stub server serving recorded responses
//! (`venue-client` and `outgoing-call-resilience` specs, ADR-008).

mod common;

use std::time::{Duration, Instant};

use uuid::Uuid;

use eventManagement_api::api::middleware::with_deadline;
use eventManagement_api::config::{BreakerConfig, RetryConfig};
use eventManagement_api::core::error::AppError;
use eventManagement_api::service::{MapZone, VenueClient};

use common::venue_stub::{FIXTURE_ZONES, Scripted, VenueStub, large_map, test_breaker, test_retry};

const TIMEOUT: Duration = Duration::from_secs(2);
const TOKEN: &str = "organizer-token";

fn unprocessable(result: Result<impl std::fmt::Debug, AppError>) -> String {
    match result {
        Err(AppError::UnprocessableEntity(message)) => message,
        other => panic!("expected 422, got {other:?}"),
    }
}

fn unavailable(result: Result<impl std::fmt::Debug, AppError>) -> Option<u64> {
    match result {
        Err(AppError::ServiceUnavailable { retry_after, .. }) => retry_after,
        other => panic!("expected 503, got {other:?}"),
    }
}

// --- Read the latest seat map with the caller's token ----------------------

#[tokio::test]
async fn reads_the_latest_map_with_the_forwarded_token() {
    let stub = VenueStub::start().await;
    let venue = Uuid::new_v4();
    stub.add_venue(venue, 2);
    stub.add_map(
        venue,
        2,
        common::venue_stub::map_with_zones(venue, 2, &FIXTURE_ZONES),
    );
    let client = stub.client(TIMEOUT, test_retry(), test_breaker());

    let map = client.latest_map(venue, TOKEN).await.unwrap();
    assert_eq!(map.version, 2);
    assert_eq!(
        map.zones,
        FIXTURE_ZONES
            .iter()
            .map(|(id, name)| MapZone {
                id: id.to_string(),
                name: name.to_string()
            })
            .collect::<Vec<_>>()
    );

    let received = stub.received();
    assert_eq!(received.len(), 2);
    assert_eq!(received[0].path, format!("/venues/{venue}"));
    assert_eq!(received[1].path, format!("/venues/{venue}/map?version=2"));
    for request in received {
        assert_eq!(
            request.authorization.as_deref(),
            Some("Bearer organizer-token")
        );
    }
}

// --- Venue Service answers mapped ---------------------------------------------

#[tokio::test]
async fn unknown_venue_is_422() {
    let stub = VenueStub::start().await;
    let venue = Uuid::new_v4();
    let client = stub.client(TIMEOUT, test_retry(), test_breaker());
    let message = unprocessable(client.latest_map(venue, TOKEN).await);
    assert_eq!(message, format!("Venue {venue} does not exist"));
    assert_eq!(stub.received().len(), 1, "a 404 is not retried");
}

#[tokio::test]
async fn venue_without_a_map_is_422() {
    let stub = VenueStub::start().await;
    let client = stub.client(TIMEOUT, test_retry(), test_breaker());

    let no_version = Uuid::new_v4();
    stub.add_venue(no_version, 0);
    assert!(unprocessable(client.latest_map(no_version, TOKEN).await).contains("no seat map"));
    assert_eq!(
        stub.received().len(),
        1,
        "no map request for latestMapVersion 0"
    );

    let map_missing = Uuid::new_v4();
    stub.add_venue(map_missing, 1);
    assert!(unprocessable(client.latest_map(map_missing, TOKEN).await).contains("no seat map"));
}

#[tokio::test]
async fn rejected_token_is_503_and_not_retried() {
    for status in [401, 403] {
        let stub = VenueStub::start().await;
        let venue = Uuid::new_v4();
        stub.add_fixture_venue(venue);
        stub.script(&[Scripted::status(status)]);
        let client = stub.client(TIMEOUT, test_retry(), test_breaker());
        unavailable(client.latest_map(venue, TOKEN).await);
        assert_eq!(stub.received().len(), 1, "{status} must not be retried");
    }
}

// --- Large seat maps -------------------------------------------------------------

#[tokio::test]
async fn map_at_the_size_limit_is_read_within_the_default_timeout() {
    let stub = VenueStub::start().await;
    let venue = Uuid::new_v4();
    stub.add_venue(venue, 1);
    stub.add_map(venue, 1, large_map(venue, 200, 50_000));
    let client = stub.client(Duration::from_millis(2000), test_retry(), test_breaker());

    let started = Instant::now();
    let map = client.latest_map(venue, TOKEN).await.unwrap();
    assert_eq!(map.zones.len(), 200);
    assert!(
        started.elapsed() < Duration::from_millis(2000),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(stub.received().len(), 2, "no attempt timed out");
}

// --- Retries -------------------------------------------------------------------

#[tokio::test]
async fn retry_then_success() {
    let stub = VenueStub::start().await;
    let venue = Uuid::new_v4();
    stub.add_fixture_venue(venue);
    stub.script(&[Scripted::status(503)]);
    let client = stub.client(TIMEOUT, test_retry(), test_breaker());
    assert_eq!(client.latest_map(venue, TOKEN).await.unwrap().version, 1);
    assert_eq!(stub.received().len(), 3, "venue twice, then the map");
}

#[tokio::test]
async fn every_transient_status_is_retried() {
    for status in [429, 502, 503, 504] {
        let stub = VenueStub::start().await;
        let venue = Uuid::new_v4();
        stub.add_fixture_venue(venue);
        stub.script(&[Scripted::status(status)]);
        let client = stub.client(TIMEOUT, test_retry(), test_breaker());
        assert!(client.latest_map(venue, TOKEN).await.is_ok(), "{status}");
    }
}

#[tokio::test]
async fn other_server_errors_are_not_retried() {
    let stub = VenueStub::start().await;
    let venue = Uuid::new_v4();
    stub.add_fixture_venue(venue);
    stub.script(&[Scripted::status(500)]);
    let client = stub.client(TIMEOUT, test_retry(), test_breaker());
    unavailable(client.latest_map(venue, TOKEN).await);
    assert_eq!(stub.received().len(), 1);
}

#[tokio::test]
async fn retry_after_from_venue_service_is_respected() {
    let stub = VenueStub::start().await;
    let venue = Uuid::new_v4();
    stub.add_fixture_venue(venue);
    stub.script(&[Scripted::status(429).with_retry_after(1)]);
    let client = stub.client(TIMEOUT, test_retry(), test_breaker());
    let started = Instant::now();
    assert!(client.latest_map(venue, TOKEN).await.is_ok());
    assert!(
        started.elapsed() >= Duration::from_secs(1),
        "{:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn exhausted_retries_are_503() {
    let stub = VenueStub::start().await;
    let venue = Uuid::new_v4();
    stub.add_fixture_venue(venue);
    stub.script(&[Scripted::status(503); 3]);
    let client = stub.client(TIMEOUT, test_retry(), test_breaker());
    assert_eq!(unavailable(client.latest_map(venue, TOKEN).await), None);
    assert_eq!(stub.received().len(), 3);
}

#[tokio::test]
async fn no_attempt_past_the_request_deadline() {
    let stub = VenueStub::start().await;
    let venue = Uuid::new_v4();
    stub.add_fixture_venue(venue);
    stub.script(&[Scripted::status(503); 10]);
    let retry = RetryConfig {
        max_attempts: 10,
        base_delay: Duration::from_millis(20),
        max_delay: Duration::from_millis(40),
    };
    let client = stub.client(Duration::from_millis(300), retry, test_breaker());

    let started = Instant::now();
    let deadline = tokio::time::Instant::now() + Duration::from_millis(400);
    let result = with_deadline(deadline, client.latest_map(venue, TOKEN)).await;
    unavailable(result);
    assert!(
        stub.received().len() < 10,
        "{} attempts",
        stub.received().len()
    );
    assert!(
        started.elapsed() < Duration::from_millis(400),
        "{:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn slow_answer_is_cut_at_the_attempt_timeout() {
    let stub = VenueStub::start().await;
    let venue = Uuid::new_v4();
    stub.add_fixture_venue(venue);
    stub.script(&[Scripted::status(200).with_delay(Duration::from_secs(2))]);
    let retry = RetryConfig {
        max_attempts: 1,
        ..test_retry()
    };
    let client = stub.client(Duration::from_millis(200), retry, test_breaker());
    let started = Instant::now();
    unavailable(client.latest_map(venue, TOKEN).await);
    let elapsed = started.elapsed();
    assert!(
        elapsed >= Duration::from_millis(200) && elapsed < Duration::from_secs(1),
        "{elapsed:?}"
    );
}

// --- Circuit breaker -------------------------------------------------------------

fn breaker(open: Duration) -> BreakerConfig {
    BreakerConfig {
        failure_threshold: 2,
        open_duration: open,
    }
}

fn single_attempt() -> RetryConfig {
    RetryConfig {
        max_attempts: 1,
        ..test_retry()
    }
}

#[tokio::test]
async fn breaker_opens_after_consecutive_failures() {
    let stub = VenueStub::start().await;
    let venue = Uuid::new_v4();
    stub.add_fixture_venue(venue);
    stub.script(&[Scripted::status(503); 2]);
    let client = stub.client(TIMEOUT, single_attempt(), breaker(Duration::from_secs(30)));

    unavailable(client.latest_map(venue, TOKEN).await);
    unavailable(client.latest_map(venue, TOKEN).await);
    let before = stub.received().len();
    let retry_after = unavailable(client.latest_map(venue, TOKEN).await);
    assert_eq!(
        stub.received().len(),
        before,
        "an open breaker does not call Venue Service"
    );
    let retry_after = retry_after.expect("an open breaker sends Retry-After");
    assert!((1..=30).contains(&retry_after), "{retry_after}");
}

#[tokio::test]
async fn trial_call_success_closes_the_breaker() {
    let stub = VenueStub::start().await;
    let venue = Uuid::new_v4();
    stub.add_fixture_venue(venue);
    stub.script(&[Scripted::status(503); 2]);
    let client = stub.client(
        TIMEOUT,
        single_attempt(),
        breaker(Duration::from_millis(300)),
    );

    unavailable(client.latest_map(venue, TOKEN).await);
    unavailable(client.latest_map(venue, TOKEN).await);
    tokio::time::sleep(Duration::from_millis(350)).await;
    assert!(client.latest_map(venue, TOKEN).await.is_ok());
    assert!(client.latest_map(venue, TOKEN).await.is_ok());
}

#[tokio::test]
async fn trial_call_failure_opens_the_breaker_again() {
    let stub = VenueStub::start().await;
    let venue = Uuid::new_v4();
    stub.add_fixture_venue(venue);
    stub.script(&[Scripted::status(503); 3]);
    let client = stub.client(
        TIMEOUT,
        single_attempt(),
        breaker(Duration::from_millis(300)),
    );

    unavailable(client.latest_map(venue, TOKEN).await);
    unavailable(client.latest_map(venue, TOKEN).await);
    tokio::time::sleep(Duration::from_millis(350)).await;
    unavailable(client.latest_map(venue, TOKEN).await);
    let before = stub.received().len();
    assert!(unavailable(client.latest_map(venue, TOKEN).await).is_some());
    assert_eq!(stub.received().len(), before);
}

#[tokio::test]
async fn client_errors_keep_the_breaker_closed() {
    let stub = VenueStub::start().await;
    let client = stub.client(TIMEOUT, single_attempt(), breaker(Duration::from_secs(30)));
    for _ in 0..5 {
        unprocessable(client.latest_map(Uuid::new_v4(), TOKEN).await);
    }
    assert_eq!(stub.received().len(), 5, "every call reached Venue Service");
}
