//! Service-level tests: request time parsing (ADR-010) and configured page sizes
//! (ADR-006) on a real database.

mod common;

use std::sync::Arc;

use eventManagement_api::{
    config::PaginationConfig,
    core::error::AppError,
    model::dtos::{PublicEventsQuery, RequestTime},
    repository::SeaOrmEventRepository,
    service::{EventService, request_time::parse_request_time},
};

use common::auth::ORGANIZER_ID;
use common::db::TestDb;
use common::fixtures::{insert, published};

// ==================== Request times (ADR-010) ====================

#[test]
fn test_request_time_with_offset_is_converted_to_utc() {
    let parsed =
        parse_request_time(&RequestTime("2099-12-01T10:00:00-06:00".into()), "date").unwrap();
    assert_eq!(parsed.to_rfc3339(), "2099-12-01T16:00:00+00:00");

    let zulu = parse_request_time(&RequestTime("2099-12-01T16:00:00Z".into()), "date").unwrap();
    assert_eq!(parsed, zulu);
}

#[test]
fn test_request_time_without_offset_is_422() {
    let err = parse_request_time(&RequestTime("2099-12-01T10:00:00".into()), "date").unwrap_err();
    match err {
        AppError::UnprocessableEntity(msg) => {
            assert!(msg.contains("date"), "{msg}");
            assert!(msg.contains("timezone offset"), "{msg}");
        }
        other => panic!("expected 422, got {other:?}"),
    }
}

#[test]
fn test_request_time_that_is_not_a_time_is_400() {
    let err = parse_request_time(&RequestTime("tomorrow".into()), "date").unwrap_err();
    assert!(matches!(err, AppError::BadRequest(_)), "{err:?}");
}

#[test]
fn test_request_time_that_is_not_a_string_is_rejected_by_parsing() {
    // A JSON number never becomes a RequestTime; the body extractor turns this into a 400.
    let parsed: Result<RequestTime, _> = serde_json::from_str("1700000000");
    assert!(parsed.is_err());
}

// ==================== Configured page sizes (ADR-006) ====================

/// A service with these page sizes on a database holding `count` published events.
async fn service_with_events(
    db: &TestDb,
    count: i64,
    default_page_size: u64,
    max_page_size: u64,
) -> EventService {
    for day in 0..count {
        insert(&db.conn, published(ORGANIZER_ID, 20 + day)).await;
    }
    EventService::new(
        Arc::new(SeaOrmEventRepository::new(db.conn.clone())),
        PaginationConfig {
            default_page_size,
            max_page_size,
        },
        common::VISIBILITY_LEAD_DAYS,
        common::IDEMPOTENCY_KEY_TTL,
        common::venue_client(common::NO_VENUE_SERVICE),
    )
}

fn page_query(page: Option<u64>, per_page: Option<u64>) -> PublicEventsQuery {
    PublicEventsQuery {
        page,
        per_page,
        ..PublicEventsQuery::default()
    }
}

#[tokio::test]
async fn test_list_uses_configured_default_page_size() {
    let db = TestDb::new().await;
    let service = service_with_events(&db, 9, 7, 50).await;
    let page = service.list_events(page_query(None, None)).await.unwrap();
    assert_eq!(page.per_page, 7);
    assert_eq!(page.items.len(), 7);
    assert_eq!(page.total_items, 9);
    assert_eq!(page.total_pages, 2);
}

#[tokio::test]
async fn test_list_clamps_to_configured_maximum() {
    let db = TestDb::new().await;
    let service = service_with_events(&db, 3, 7, 50).await;
    let page = service
        .list_events(page_query(None, Some(500)))
        .await
        .unwrap();
    assert_eq!(page.per_page, 50);
    let page = service
        .list_events(page_query(None, Some(0)))
        .await
        .unwrap();
    assert_eq!(page.per_page, 1);
}

#[tokio::test]
async fn test_list_page_zero_is_page_one() {
    let db = TestDb::new().await;
    let service = service_with_events(&db, 3, 7, 50).await;
    let zero = service
        .list_events(page_query(Some(0), Some(2)))
        .await
        .unwrap();
    let one = service
        .list_events(page_query(Some(1), Some(2)))
        .await
        .unwrap();
    assert_eq!(zero.page, 1);
    assert_eq!(zero, one);
}
