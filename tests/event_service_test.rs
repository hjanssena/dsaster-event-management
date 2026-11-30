mod common;

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use chrono::{Duration, Utc};
use sea_orm::{ConnectOptions, Database, DatabaseConnection};
use tracing::instrument::WithSubscriber;
use tracing_subscriber::layer::SubscriberExt;
use uuid::Uuid;

use eventManagement_api::{
    config::PaginationConfig,
    core::error::AppError,
    model::dtos::{
        CreateEventRequestDto, MyEventsQueryDto, PublicEventsQueryDto, RequestTime,
        UpdateEventRequestDto,
    },
    repository::SeaOrmEventRepository,
    service::{
        EventService, Identity, MockVenueClient, VenueClient, request_time::parse_request_time,
    },
};

use common::db::TestDb;
use common::fixtures::{EventSeed, count_events};

fn pagination(default_page_size: u64, max_page_size: u64) -> PaginationConfig {
    PaginationConfig {
        default_page_size,
        max_page_size,
    }
}

fn identity(role: &str) -> Identity {
    Identity {
        id: Uuid::new_v4(),
        role: role.to_string(),
    }
}

fn service_with(
    db: &DatabaseConnection,
    venue_client: Arc<dyn VenueClient>,
    page_sizes: PaginationConfig,
) -> EventService {
    EventService::new(
        Arc::new(SeaOrmEventRepository::new(db.clone())),
        venue_client,
        page_sizes,
    )
}

fn default_service(db: &DatabaseConnection) -> EventService {
    service_with(
        db,
        Arc::new(MockVenueClient::new_permissive()),
        pagination(10, 100),
    )
}

// ==================== Read Operations ====================

#[tokio::test]
async fn test_get_event_by_id_returns_published_event_to_anyone_and_excludes_soft_deleted_zones() {
    let db = TestDb::new().await;
    let organizer_id = Uuid::new_v4();
    let venue_id = Uuid::new_v4();
    let starts_at = Utc::now() + Duration::days(30);

    let event_id = EventSeed::published(organizer_id, venue_id, "Festival Metal", starts_at)
        .with_artist(Some("D-Saster Band"))
        .with_tour(Some("World Tour"))
        .with_support_acts(&["Opener A", "Opener B"])
        .with_poster_url(Some("https://cdn.dsaster.com/poster.png"))
        .clear_zones()
        .with_zone("z-pit", "Pit", Some(65_000))
        .with_zone("z-upper", "Upper Tier", Some(30_000))
        .with_deleted_zone("z-old", "Legacy Floor", Some(10_000))
        .insert(&db.conn)
        .await;

    let service = default_service(&db.conn);
    let result = service.get_event_by_id(event_id, None).await.unwrap();

    assert_eq!(result.id, event_id);
    assert_eq!(result.name, "Festival Metal");
    assert_eq!(result.status, "Scheduled");
    assert_eq!(result.currency, "USD");
    assert_eq!(result.venue_id, Some(venue_id));
    assert_eq!(result.venue_map_version, Some(1));
    assert_eq!(result.support_acts, vec!["Opener A", "Opener B"]);
    assert_eq!(result.zones.len(), 2);
    assert_eq!(result.zones[0].venue_zone_id, "z-pit");
    assert_eq!(result.zones[0].price, Some(65_000));
    assert_eq!(result.zones[1].venue_zone_id, "z-upper");
    assert_eq!(result.zones[1].price, Some(30_000));
}

#[tokio::test]
async fn test_get_event_by_id_visibility_for_unpublished_events() {
    let db = TestDb::new().await;
    let owner = identity("ORGANIZER");
    let other_organizer = identity("ORGANIZER");
    let venue_owner_same_sub = Identity {
        id: owner.id,
        role: "VENUE_OWNER".to_string(),
    };

    let draft_id = EventSeed::draft(owner.id, "Secret Draft")
        .insert(&db.conn)
        .await;
    let scheduled_id = EventSeed::scheduled_unpublished(
        owner.id,
        Uuid::new_v4(),
        "Unpublished Show",
        Utc::now() + Duration::days(30),
    )
    .insert(&db.conn)
    .await;

    let service = default_service(&db.conn);

    for event_id in [draft_id, scheduled_id] {
        let visible = service
            .get_event_by_id(event_id, Some(&owner))
            .await
            .unwrap();
        assert_eq!(visible.id, event_id);

        assert!(matches!(
            service.get_event_by_id(event_id, None).await,
            Err(AppError::NotFound(_))
        ));
        assert!(matches!(
            service
                .get_event_by_id(event_id, Some(&other_organizer))
                .await,
            Err(AppError::NotFound(_))
        ));
        assert!(matches!(
            service
                .get_event_by_id(event_id, Some(&venue_owner_same_sub))
                .await,
            Err(AppError::NotFound(_))
        ));
    }
}

#[tokio::test]
async fn test_get_event_by_id_not_found() {
    let db = TestDb::new().await;
    let service = default_service(&db.conn);
    let non_existent_id = Uuid::new_v4();

    let err = service
        .get_event_by_id(non_existent_id, None)
        .await
        .unwrap_err();
    match err {
        AppError::NotFound(msg) => assert!(msg.contains(&non_existent_id.to_string())),
        other => panic!("expected AppError::NotFound, got {other:?}"),
    }
}

#[tokio::test]
async fn test_get_events_returns_only_upcoming_published_soonest_first_with_active_min_price() {
    let db = TestDb::new().await;
    let organizer_id = Uuid::new_v4();
    let venue_id = Uuid::new_v4();

    EventSeed::draft(organizer_id, "Draft")
        .insert(&db.conn)
        .await;
    EventSeed::scheduled_unpublished(
        organizer_id,
        venue_id,
        "Unpublished Scheduled",
        Utc::now() + Duration::days(5),
    )
    .insert(&db.conn)
    .await;
    EventSeed::published(
        organizer_id,
        venue_id,
        "Past Published",
        Utc::now() - Duration::hours(1),
    )
    .insert(&db.conn)
    .await;

    let later_id = EventSeed::published(
        organizer_id,
        venue_id,
        "Later Show",
        Utc::now() + Duration::days(20),
    )
    .clear_zones()
    .with_zone("z-vip", "VIP", Some(90_000))
    .insert(&db.conn)
    .await;

    let sooner_id = EventSeed::published(
        organizer_id,
        venue_id,
        "Sooner Show",
        Utc::now() + Duration::days(10),
    )
    .clear_zones()
    .with_zone("z-pit", "Pit", Some(65_000))
    .with_zone("z-upper", "Upper", Some(30_000))
    .with_deleted_zone("z-old", "Cheaper Deleted", Some(5_000))
    .insert(&db.conn)
    .await;

    let service = default_service(&db.conn);
    let result = service
        .get_events(PublicEventsQueryDto::default())
        .await
        .unwrap();

    assert_eq!(result.total_items, 2);
    assert_eq!(result.items.len(), 2);
    assert_eq!(result.items[0].id, sooner_id);
    assert_eq!(result.items[0].min_price, Some(30_000));
    assert_eq!(result.items[0].currency, "USD");
    assert_eq!(result.items[1].id, later_id);
    assert_eq!(result.items[1].min_price, Some(90_000));
}

#[tokio::test]
async fn test_get_events_pagination_and_filters() {
    let db = TestDb::new().await;
    let org_a = Uuid::new_v4();
    let org_b = Uuid::new_v4();
    let venue_a = Uuid::new_v4();
    let venue_b = Uuid::new_v4();

    for i in 1..=12 {
        EventSeed::published(
            org_a,
            venue_a,
            &format!("OrgA VenueA #{i}"),
            Utc::now() + Duration::days(i),
        )
        .insert(&db.conn)
        .await;
    }
    EventSeed::published(
        org_b,
        venue_b,
        "OrgB VenueB",
        Utc::now() + Duration::days(15),
    )
    .insert(&db.conn)
    .await;

    let service = service_with(
        &db.conn,
        Arc::new(MockVenueClient::new_permissive()),
        pagination(5, 8),
    );

    let default_page = service
        .get_events(PublicEventsQueryDto::default())
        .await
        .unwrap();
    assert_eq!(default_page.page, 1);
    assert_eq!(default_page.per_page, 5);
    assert_eq!(default_page.total_items, 13);
    assert_eq!(default_page.total_pages, 3);
    assert_eq!(default_page.items.len(), 5);

    let clamped = service
        .get_events(PublicEventsQueryDto {
            page: Some(0),
            per_page: Some(500),
            venue_id: None,
            organizer_id: None,
        })
        .await
        .unwrap();
    assert_eq!(clamped.page, 1);
    assert_eq!(clamped.per_page, 8);
    assert_eq!(clamped.items.len(), 8);

    let by_venue = service
        .get_events(PublicEventsQueryDto {
            venue_id: Some(venue_b),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(by_venue.total_items, 1);
    assert_eq!(by_venue.items[0].venue_id, venue_b);

    let by_organizer = service
        .get_events(PublicEventsQueryDto {
            organizer_id: Some(org_b),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(by_organizer.total_items, 1);
    assert_eq!(by_organizer.items[0].name, "OrgB VenueB");
}

struct SqlQueryCounter {
    count: Arc<AtomicUsize>,
}

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for SqlQueryCounter {
    fn on_event(
        &self,
        event: &tracing::Event<'_>,
        _ctx: tracing_subscriber::layer::Context<'_, S>,
    ) {
        if event.metadata().target() == "sqlx::query" {
            self.count.fetch_add(1, Ordering::SeqCst);
        }
    }
}

#[tokio::test]
async fn test_get_events_does_not_run_n_plus_one_queries() {
    let db = TestDb::new().await;
    let organizer_id = Uuid::new_v4();
    let venue_id = Uuid::new_v4();

    for i in 1..=25 {
        let base_price = i * 1_000;
        EventSeed::published(
            organizer_id,
            venue_id,
            &format!("Batch Event {i}"),
            Utc::now() + Duration::days(i),
        )
        .clear_zones()
        .with_zone("z-upper", "Upper", Some(base_price))
        .with_zone("z-lower", "Lower", Some(base_price + 10_000))
        .with_zone("z-pit", "Pit", Some(base_price + 20_000))
        .insert(&db.conn)
        .await;
    }

    let mut options = ConnectOptions::new(db.url().to_string());
    options.max_connections(2).sqlx_logging(true);
    let logged_conn = Database::connect(options).await.unwrap();
    let service = default_service(&logged_conn);

    let query_count = Arc::new(AtomicUsize::new(0));
    let subscriber = tracing_subscriber::registry().with(SqlQueryCounter {
        count: query_count.clone(),
    });

    let page = service
        .get_events(PublicEventsQueryDto {
            page: Some(1),
            per_page: Some(25),
            venue_id: None,
            organizer_id: None,
        })
        .with_subscriber(subscriber)
        .await
        .unwrap();

    assert_eq!(page.items.len(), 25);
    assert_eq!(page.items[0].min_price, Some(1_000));
    assert_eq!(page.items[24].min_price, Some(25_000));

    let executed = query_count.load(Ordering::SeqCst);
    assert!(
        (1..=3).contains(&executed),
        "expected constant query count (1..=3), executed {executed} SQL queries for 25 events"
    );

    logged_conn.close().await.unwrap();
}

#[tokio::test]
async fn test_get_my_events_returns_owned_states_ordered_by_updated_at_desc_and_validates_status() {
    let db = TestDb::new().await;
    let owner = identity("ORGANIZER");
    let other = identity("ORGANIZER");
    let venue_id = Uuid::new_v4();
    let base = Utc::now() - Duration::hours(10);

    let oldest_id = EventSeed::draft(owner.id, "Oldest Draft")
        .with_timestamps(base, base + Duration::hours(1))
        .insert(&db.conn)
        .await;
    let mid_id = EventSeed::scheduled_unpublished(
        owner.id,
        venue_id,
        "Unpublished Scheduled",
        Utc::now() + Duration::days(15),
    )
    .with_timestamps(base, base + Duration::hours(3))
    .insert(&db.conn)
    .await;
    let newest_past_id = EventSeed::published(
        owner.id,
        venue_id,
        "Past Published",
        Utc::now() - Duration::hours(2),
    )
    .with_timestamps(base, base + Duration::hours(5))
    .insert(&db.conn)
    .await;

    // Another organizer's event must never appear.
    EventSeed::published(
        other.id,
        venue_id,
        "Foreign Event",
        Utc::now() + Duration::days(10),
    )
    .with_timestamps(base, base + Duration::hours(9))
    .insert(&db.conn)
    .await;

    let service = default_service(&db.conn);

    let all = service
        .get_my_events(MyEventsQueryDto::default(), &owner)
        .await
        .unwrap();
    assert_eq!(all.total_items, 3);
    let ids: Vec<Uuid> = all.items.iter().map(|item| item.id).collect();
    assert_eq!(ids, vec![newest_past_id, mid_id, oldest_id]);

    let drafts = service
        .get_my_events(
            MyEventsQueryDto {
                status: Some("Draft".to_string()),
                ..Default::default()
            },
            &owner,
        )
        .await
        .unwrap();
    assert_eq!(drafts.total_items, 1);
    assert_eq!(drafts.items[0].id, oldest_id);

    let scheduled = service
        .get_my_events(
            MyEventsQueryDto {
                status: Some("Scheduled".to_string()),
                ..Default::default()
            },
            &owner,
        )
        .await
        .unwrap();
    assert_eq!(scheduled.total_items, 2);

    for bad_status in ["", "draft", "scheduled", "Published", "Cancelled"] {
        let err = service
            .get_my_events(
                MyEventsQueryDto {
                    status: Some(bad_status.to_string()),
                    ..Default::default()
                },
                &owner,
            )
            .await
            .unwrap_err();
        assert!(matches!(err, AppError::BadRequest(_)), "{bad_status}");
    }

    let forbidden = service
        .get_my_events(MyEventsQueryDto::default(), &identity("VENUE_OWNER"))
        .await
        .unwrap_err();
    assert!(matches!(forbidden, AppError::Forbidden(_)));
}

// ==================== Transitional POST & PATCH ====================

#[tokio::test]
async fn test_create_event_success_and_owner_can_read_draft() {
    let db = TestDb::new().await;
    let service = default_service(&db.conn);
    let venue_id = Uuid::new_v4();
    let future_date = Utc::now() + Duration::days(30);
    let organizer = identity("ORGANIZER");

    let confirmation = service
        .create_event(
            CreateEventRequestDto {
                name: "Arctic Monkeys Live".to_string(),
                artist: "Arctic Monkeys".to_string(),
                date: future_date.into(),
                venue_id,
                description: None,
            },
            &organizer,
        )
        .await
        .unwrap();

    assert_eq!(confirmation.name, "Arctic Monkeys Live");
    assert_eq!(confirmation.artist, "Arctic Monkeys");
    assert_eq!(confirmation.venue_id, venue_id);
    assert_eq!(confirmation.status, "Draft");

    let queried = service
        .get_event_by_id(confirmation.id, Some(&organizer))
        .await
        .unwrap();
    assert_eq!(queried.organizer_id, organizer.id);
    assert_eq!(queried.version, 1);
    assert_eq!(queried.venue_id, Some(venue_id));
    assert_eq!(queried.venue_map_version, Some(1));
    assert!(queried.published_at.is_none());

    assert!(matches!(
        service.get_event_by_id(confirmation.id, None).await,
        Err(AppError::NotFound(_))
    ));
}

#[tokio::test]
async fn test_create_event_validation_and_role_errors() {
    let db = TestDb::new().await;
    let valid_venue = Uuid::new_v4();
    let service = service_with(
        &db.conn,
        Arc::new(MockVenueClient::new_with_venues(HashSet::from([
            valid_venue,
        ]))),
        pagination(10, 100),
    );
    let organizer = identity("ORGANIZER");

    let empty_name = service
        .create_event(
            CreateEventRequestDto {
                name: "   ".to_string(),
                artist: "Band".to_string(),
                date: (Utc::now() + Duration::days(10)).into(),
                venue_id: valid_venue,
                description: None,
            },
            &organizer,
        )
        .await
        .unwrap_err();
    assert!(matches!(empty_name, AppError::BadRequest(_)));

    let empty_artist = service
        .create_event(
            CreateEventRequestDto {
                name: "Show".to_string(),
                artist: "".to_string(),
                date: (Utc::now() + Duration::days(10)).into(),
                venue_id: valid_venue,
                description: None,
            },
            &organizer,
        )
        .await
        .unwrap_err();
    assert!(matches!(empty_artist, AppError::BadRequest(_)));

    let past_date = service
        .create_event(
            CreateEventRequestDto {
                name: "Show".to_string(),
                artist: "Band".to_string(),
                date: (Utc::now() - Duration::days(1)).into(),
                venue_id: valid_venue,
                description: None,
            },
            &organizer,
        )
        .await
        .unwrap_err();
    assert!(matches!(past_date, AppError::BadRequest(_)));

    let missing_venue = service
        .create_event(
            CreateEventRequestDto {
                name: "Show".to_string(),
                artist: "Band".to_string(),
                date: (Utc::now() + Duration::days(10)).into(),
                venue_id: Uuid::new_v4(),
                description: None,
            },
            &organizer,
        )
        .await
        .unwrap_err();
    assert!(matches!(missing_venue, AppError::UnprocessableEntity(_)));

    let forbidden = service
        .create_event(
            CreateEventRequestDto {
                name: "Show".to_string(),
                artist: "Band".to_string(),
                date: (Utc::now() + Duration::days(10)).into(),
                venue_id: valid_venue,
                description: None,
            },
            &identity("VENUE_OWNER"),
        )
        .await
        .unwrap_err();
    assert!(matches!(forbidden, AppError::Forbidden(_)));
    assert_eq!(count_events(&db.conn).await, 0);
}

#[tokio::test]
async fn test_update_event_success_and_ownership_checks() {
    let db = TestDb::new().await;
    let old_venue = Uuid::new_v4();
    let new_venue = Uuid::new_v4();
    let service = service_with(
        &db.conn,
        Arc::new(MockVenueClient::new_with_venues(HashSet::from([new_venue]))),
        pagination(10, 100),
    );
    let owner = identity("ORGANIZER");
    let other_organizer = identity("ORGANIZER");
    let venue_owner = identity("VENUE_OWNER");

    let event_id = EventSeed::draft(owner.id, "Original Event")
        .with_artist(Some("Original Artist"))
        .with_venue(old_venue, 1)
        .with_event_starts_at(Utc::now() + Duration::days(20))
        .insert(&db.conn)
        .await;

    assert!(matches!(
        service
            .update_event(
                event_id,
                UpdateEventRequestDto {
                    name: Some("Forbidden".to_string()),
                    artist: None,
                    date: None,
                    venue_id: None,
                },
                &venue_owner,
            )
            .await,
        Err(AppError::Forbidden(_))
    ));

    assert!(matches!(
        service
            .update_event(
                event_id,
                UpdateEventRequestDto {
                    name: Some("Hijacked".to_string()),
                    artist: None,
                    date: None,
                    venue_id: None,
                },
                &other_organizer,
            )
            .await,
        Err(AppError::NotFound(_))
    ));

    let next_date = Utc::now() + Duration::days(60);
    let updated = service
        .update_event(
            event_id,
            UpdateEventRequestDto {
                name: Some("  Updated Event  ".to_string()),
                artist: Some("  Updated Artist  ".to_string()),
                date: Some(next_date.into()),
                venue_id: Some(new_venue),
            },
            &owner,
        )
        .await
        .unwrap();

    assert_eq!(updated.id, event_id);
    assert_eq!(updated.name, "Updated Event");
    assert_eq!(updated.artist.as_deref(), Some("Updated Artist"));
    assert_eq!(updated.venue_id, Some(new_venue));
    assert_eq!(updated.version, 2);
}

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
    let parsed: Result<RequestTime, _> = serde_json::from_str("1700000000");
    assert!(parsed.is_err());
}

#[tokio::test]
async fn test_create_event_date_without_offset_is_422() {
    let db = TestDb::new().await;
    let service = default_service(&db.conn);
    let err = service
        .create_event(
            CreateEventRequestDto {
                name: "Arctic Monkeys Live".to_string(),
                artist: "Arctic Monkeys".to_string(),
                date: RequestTime("2099-12-01T10:00:00".into()),
                venue_id: Uuid::new_v4(),
                description: None,
            },
            &identity("ORGANIZER"),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, AppError::UnprocessableEntity(_)), "{err:?}");
}

#[tokio::test]
async fn test_update_event_date_without_offset_is_422() {
    let db = TestDb::new().await;
    let owner = identity("ORGANIZER");
    let event_id = EventSeed::draft(owner.id, "Show").insert(&db.conn).await;
    let service = default_service(&db.conn);

    let err = service
        .update_event(
            event_id,
            UpdateEventRequestDto {
                name: None,
                artist: None,
                date: Some(RequestTime("2099-12-01T10:00:00".into())),
                venue_id: None,
            },
            &owner,
        )
        .await
        .unwrap_err();
    assert!(matches!(err, AppError::UnprocessableEntity(_)), "{err:?}");
}
