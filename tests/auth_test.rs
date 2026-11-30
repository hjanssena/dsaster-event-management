//! Authentication through the real router, real `HS256` verifier (ADR-007),
//! and real PostgreSQL database harness (ADR-011).

mod common;

use std::sync::Arc;

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode, header},
    response::Response,
    routing::get,
};
use chrono::{Duration, Utc};
use sea_orm::DatabaseConnection;
use tower::ServiceExt;
use uuid::Uuid;

use eventManagement_api::{
    AppState, api,
    api::auth::MaybeAuthenticated,
    config::{AppConfig, HttpConfig, PaginationConfig},
    model::dtos::{EventConfirmationDto, EventResponseDto},
    repository::SeaOrmEventRepository,
    service::{EventService, Hs256TokenVerifier, MockVenueClient, TokenVerifier},
};

use common::auth::{
    ORGANIZER_ID, TEST_JWT_SECRET, bearer, expired_token, organizer_bearer, organizer_token,
    rejected_tokens, token_with_role, venue_owner_bearer, verifier, wrong_secret_token,
};
use common::db::TestDb;
use common::fixtures::{EventSeed, count_events};

fn state(db: DatabaseConnection, token_verifier: Arc<dyn TokenVerifier>) -> AppState {
    let repo = Arc::new(SeaOrmEventRepository::new(db.clone()));
    let event_service = Arc::new(EventService::new(
        repo,
        Arc::new(MockVenueClient::new_permissive()),
        PaginationConfig {
            default_page_size: 10,
            max_page_size: 100,
        },
    ));
    AppState {
        db,
        event_service,
        token_verifier,
        ticket_db: None,
        search_db: None,
    }
}

fn app_with(db: DatabaseConnection, token_verifier: Arc<dyn TokenVerifier>) -> Router {
    api::build_router(
        state(db, token_verifier),
        &HttpConfig {
            request_timeout: std::time::Duration::from_secs(10),
            retry_after_seconds: 2,
        },
    )
}

fn app(db: DatabaseConnection) -> Router {
    app_with(db, verifier())
}

fn create_body() -> Body {
    Body::from(
        serde_json::json!({
            "name": "Authenticated Event",
            "artist": "Artist",
            "date": (Utc::now() + Duration::days(30)).to_rfc3339(),
            "venueId": Uuid::new_v4().to_string()
        })
        .to_string(),
    )
}

fn post(authorization: Option<&str>) -> Request<Body> {
    let mut builder = Request::builder()
        .method("POST")
        .uri("/api/v1/events")
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(value) = authorization {
        builder = builder.header(header::AUTHORIZATION, value);
    }
    builder.body(create_body()).unwrap()
}

fn patch(event_id: Uuid, authorization: Option<&str>) -> Request<Body> {
    let mut builder = Request::builder()
        .method("PATCH")
        .uri(format!("/api/v1/events/{event_id}"))
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(value) = authorization {
        builder = builder.header(header::AUTHORIZATION, value);
    }
    builder
        .body(Body::from(r#"{"name":"Changed name"}"#))
        .unwrap()
}

fn get_request(uri: &str, authorization: Option<&str>) -> Request<Body> {
    let mut builder = Request::builder().uri(uri);
    if let Some(value) = authorization {
        builder = builder.header(header::AUTHORIZATION, value);
    }
    builder.body(Body::empty()).unwrap()
}

async fn seed_published_owned_event(db: &DatabaseConnection, organizer_id: Uuid) -> Uuid {
    EventSeed::published(
        organizer_id,
        Uuid::new_v4(),
        "Original name",
        Utc::now() + Duration::days(20),
    )
    .with_artist(Some("Original artist"))
    .insert(db)
    .await
}

async fn body_json(response: Response) -> serde_json::Value {
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

async fn status_and_body(response: Response) -> (StatusCode, String) {
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, String::from_utf8(bytes.to_vec()).unwrap())
}

async fn stored(db: &DatabaseConnection, id: Uuid) -> EventResponseDto {
    SeaOrmEventRepository::new(db.clone())
        .find_by_id(id)
        .await
        .unwrap()
        .unwrap()
}

/// Headers that carry no usable bearer token.
fn missing_token_headers() -> Vec<(&'static str, Option<String>)> {
    vec![
        ("no header", None),
        ("basic scheme", Some("Basic dXNlcjpwYXNz".to_string())),
        ("empty bearer", Some("Bearer ".to_string())),
    ]
}

// --- Organizer endpoints require a verified HS256 token ---------------------

#[tokio::test]
async fn valid_organizer_token_creates_the_event() {
    let db = TestDb::new().await;
    let response = app(db.conn.clone())
        .oneshot(post(Some(&organizer_bearer(ORGANIZER_ID))))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    assert_eq!(count_events(&db.conn).await, 1);
}

#[tokio::test]
async fn post_without_a_bearer_token_is_401() {
    let db = TestDb::new().await;
    let app = app(db.conn.clone());

    for (case, authorization) in missing_token_headers() {
        let response = app
            .clone()
            .oneshot(post(authorization.as_deref()))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{case}");
        assert_eq!(
            body_json(response).await["error"],
            "Missing bearer token",
            "{case}"
        );
        assert_eq!(count_events(&db.conn).await, 0, "{case}");
    }
}

#[tokio::test]
async fn post_with_a_rejected_token_is_401() {
    let db = TestDb::new().await;
    let app = app(db.conn.clone());

    for (case, token) in rejected_tokens() {
        let response = app
            .clone()
            .oneshot(post(Some(&bearer(&token))))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{case}");
        assert_eq!(
            body_json(response).await["error"],
            "Invalid or expired token",
            "{case}"
        );
        assert_eq!(count_events(&db.conn).await, 0, "{case}");
    }
}

#[tokio::test]
async fn patch_with_a_missing_or_rejected_token_is_401_and_changes_nothing() {
    let db = TestDb::new().await;
    let event_id = seed_published_owned_event(&db.conn, ORGANIZER_ID).await;
    let app = app(db.conn.clone());

    let mut cases = missing_token_headers();
    cases.extend(
        rejected_tokens()
            .into_iter()
            .map(|(case, token)| (case, Some(bearer(&token)))),
    );
    for (case, authorization) in cases {
        let response = app
            .clone()
            .oneshot(patch(event_id, authorization.as_deref()))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{case}");
        assert!(body_json(response).await["error"].is_string(), "{case}");
    }
    assert_eq!(stored(&db.conn, event_id).await.name, "Original name");
}

// --- No mock tokens in any environment ---------------------------------------

#[tokio::test]
async fn mock_token_is_401() {
    let response = app(DatabaseConnection::Disconnected)
        .oneshot(post(Some(&format!("Bearer mock:{ORGANIZER_ID}"))))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn legacy_mock_flag_changes_nothing() {
    let vars = [
        ("DATABASE_URL", "postgres://u:p@localhost/db"),
        ("JWT_SECRET", TEST_JWT_SECRET),
        ("MOCK_AUTH", "true"),
    ];
    let config = AppConfig::from_lookup(|name| {
        vars.iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| value.to_string())
    })
    .unwrap();
    let verifier: Arc<dyn TokenVerifier> =
        Arc::new(Hs256TokenVerifier::new(&config.auth.jwt_secret));

    let response = app_with(DatabaseConnection::Disconnected, verifier)
        .oneshot(post(Some(&format!("Bearer mock:{ORGANIZER_ID}"))))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

// --- Tokens are verified locally ---------------------------------------------

#[tokio::test]
async fn caller_unknown_to_event_service_is_accepted() {
    let db = TestDb::new().await;
    let response = app(db.conn.clone())
        .oneshot(post(Some(&organizer_bearer(Uuid::new_v4()))))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
}

// --- Identity comes only from the token --------------------------------------

#[tokio::test]
async fn created_event_belongs_to_the_token_subject() {
    let db = TestDb::new().await;
    let sub = Uuid::new_v4();
    let response = app(db.conn.clone())
        .oneshot(post(Some(&organizer_bearer(sub))))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);

    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let confirmation: EventConfirmationDto = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(stored(&db.conn, confirmation.id).await.organizer_id, sub);
}

// --- Organizer role required ---------------------------------------------------

#[tokio::test]
async fn venue_owner_token_is_403_on_post_and_creates_nothing() {
    let db = TestDb::new().await;
    let response = app(db.conn.clone())
        .oneshot(post(Some(&venue_owner_bearer())))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(count_events(&db.conn).await, 0);
}

#[tokio::test]
async fn venue_owner_token_is_403_on_patch_and_changes_nothing() {
    let db = TestDb::new().await;
    let event_id = seed_published_owned_event(&db.conn, ORGANIZER_ID).await;
    let response = app(db.conn.clone())
        .oneshot(patch(event_id, Some(&venue_owner_bearer())))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(stored(&db.conn, event_id).await.name, "Original name");
}

#[tokio::test]
async fn role_in_another_case_is_accepted() {
    let db = TestDb::new().await;
    let token = token_with_role(Uuid::new_v4(), "organizer");
    let response = app(db.conn.clone())
        .oneshot(post(Some(&bearer(&token))))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
}

// --- Another organizer's event is not found ------------------------------------

#[tokio::test]
async fn editing_another_organizers_event_is_404_like_a_missing_event() {
    let db = TestDb::new().await;
    let event_id = seed_published_owned_event(&db.conn, Uuid::new_v4()).await;
    let app = app(db.conn.clone());

    let foreign = app
        .clone()
        .oneshot(patch(event_id, Some(&organizer_bearer(ORGANIZER_ID))))
        .await
        .unwrap();
    assert_eq!(foreign.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        body_json(foreign).await["error"],
        format!("Event with ID {event_id} not found")
    );
    assert_eq!(stored(&db.conn, event_id).await.name, "Original name");

    let missing_id = Uuid::new_v4();
    let missing = app
        .oneshot(patch(missing_id, Some(&organizer_bearer(ORGANIZER_ID))))
        .await
        .unwrap();
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        body_json(missing).await["error"],
        format!("Event with ID {missing_id} not found")
    );
}

// --- Public endpoints treat bad tokens as anonymous ----------------------------

fn bad_tokens_for_public_endpoints() -> Vec<String> {
    vec![
        bearer(&expired_token(ORGANIZER_ID)),
        bearer(&wrong_secret_token(ORGANIZER_ID)),
        bearer("not-a-jwt"),
        venue_owner_bearer(),
        "Basic dXNlcjpwYXNz".to_string(),
    ]
}

#[tokio::test]
async fn invalid_token_on_the_public_list_is_anonymous() {
    let db = TestDb::new().await;
    seed_published_owned_event(&db.conn, ORGANIZER_ID).await;
    let app = app(db.conn.clone());

    let anonymous = status_and_body(
        app.clone()
            .oneshot(get_request("/api/v1/events", None))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(anonymous.0, StatusCode::OK);

    for authorization in bad_tokens_for_public_endpoints() {
        let with_token = status_and_body(
            app.clone()
                .oneshot(get_request("/api/v1/events", Some(&authorization)))
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(with_token, anonymous, "{authorization}");
    }
}

#[tokio::test]
async fn invalid_token_on_an_event_read_is_anonymous() {
    let db = TestDb::new().await;
    let event_id = seed_published_owned_event(&db.conn, ORGANIZER_ID).await;
    let app = app(db.conn.clone());
    let uri = format!("/api/v1/events/{event_id}");

    let anonymous =
        status_and_body(app.clone().oneshot(get_request(&uri, None)).await.unwrap()).await;
    assert_eq!(anonymous.0, StatusCode::OK);

    for authorization in bad_tokens_for_public_endpoints() {
        let with_token = status_and_body(
            app.clone()
                .oneshot(get_request(&uri, Some(&authorization)))
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(with_token, anonymous, "{authorization}");
    }
}

#[tokio::test]
async fn unpublished_event_read_is_visible_only_to_owner_and_404_for_everyone_else() {
    let db = TestDb::new().await;
    let draft_id = EventSeed::draft(ORGANIZER_ID, "Private Draft")
        .insert(&db.conn)
        .await;
    let scheduled_id = EventSeed::scheduled_unpublished(
        ORGANIZER_ID,
        Uuid::new_v4(),
        "Unpublished Scheduled",
        Utc::now() + Duration::days(30),
    )
    .insert(&db.conn)
    .await;
    let app = app(db.conn.clone());

    let venue_owner_same_sub = bearer(&token_with_role(ORGANIZER_ID, "VENUE_OWNER"));
    let other_organizer = organizer_bearer(Uuid::new_v4());
    let mut non_owner_headers: Vec<Option<String>> = vec![
        None,
        Some(venue_owner_same_sub),
        Some(other_organizer),
        Some(format!("Bearer mock:{ORGANIZER_ID}")),
    ];
    non_owner_headers.extend(bad_tokens_for_public_endpoints().into_iter().map(Some));

    for event_id in [draft_id, scheduled_id] {
        let uri = format!("/api/v1/events/{event_id}");
        let owner_res = app
            .clone()
            .oneshot(get_request(&uri, Some(&organizer_bearer(ORGANIZER_ID))))
            .await
            .unwrap();
        assert_eq!(owner_res.status(), StatusCode::OK, "{event_id}");

        let lowercase_role_res = app
            .clone()
            .oneshot(get_request(
                &uri,
                Some(&bearer(&token_with_role(ORGANIZER_ID, "organizer"))),
            ))
            .await
            .unwrap();
        assert_eq!(lowercase_role_res.status(), StatusCode::OK, "{event_id}");

        for auth in &non_owner_headers {
            let res = app
                .clone()
                .oneshot(get_request(&uri, auth.as_deref()))
                .await
                .unwrap();
            assert_eq!(res.status(), StatusCode::NOT_FOUND, "{event_id} {auth:?}");
            assert_eq!(
                body_json(res).await["error"],
                format!("Event with ID {event_id} not found")
            );
        }
    }
}

#[tokio::test]
async fn mine_requires_verified_organizer_token() {
    let db = TestDb::new().await;
    let app = app(db.conn.clone());

    let mut unauth_cases = missing_token_headers();
    unauth_cases.extend(
        rejected_tokens()
            .into_iter()
            .map(|(case, token)| (case, Some(bearer(&token)))),
    );
    for (case, authorization) in unauth_cases {
        let response = app
            .clone()
            .oneshot(get_request("/api/v1/events/mine", authorization.as_deref()))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{case}");
        assert!(body_json(response).await["error"].is_string(), "{case}");
    }

    let wrong_role = app
        .clone()
        .oneshot(get_request(
            "/api/v1/events/mine",
            Some(&venue_owner_bearer()),
        ))
        .await
        .unwrap();
    assert_eq!(wrong_role.status(), StatusCode::FORBIDDEN);

    let lowercase_organizer = app
        .oneshot(get_request(
            "/api/v1/events/mine",
            Some(&bearer(&token_with_role(ORGANIZER_ID, "organizer"))),
        ))
        .await
        .unwrap();
    assert_eq!(lowercase_organizer.status(), StatusCode::OK);
}

async fn whoami(MaybeAuthenticated(caller): MaybeAuthenticated) -> String {
    match caller {
        Some(identity) => format!("{} {}", identity.id, identity.role),
        None => "anonymous".to_string(),
    }
}

#[tokio::test]
async fn optional_authentication_identifies_valid_callers_only() {
    let app = Router::new()
        .route("/whoami", get(whoami))
        .with_state(state(DatabaseConnection::Disconnected, verifier()));

    let sub = Uuid::new_v4();
    let valid = status_and_body(
        app.clone()
            .oneshot(get_request("/whoami", Some(&bearer(&organizer_token(sub)))))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(valid, (StatusCode::OK, format!("{sub} ORGANIZER")));

    let mut anonymous_cases: Vec<Option<String>> = vec![None, Some("Bearer ".to_string())];
    anonymous_cases.extend(
        rejected_tokens()
            .into_iter()
            .map(|(_, token)| Some(bearer(&token))),
    );
    for authorization in anonymous_cases {
        let response = status_and_body(
            app.clone()
                .oneshot(get_request("/whoami", authorization.as_deref()))
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(
            response,
            (StatusCode::OK, "anonymous".to_string()),
            "{authorization:?}"
        );
    }
}

// --- Schema: events no longer reference partners --------------------------------

async fn organizer_fk_exists(conn: &sea_orm::DatabaseConnection) -> bool {
    use sea_orm::{ConnectionTrait, DbBackend, Statement};
    conn.query_one(Statement::from_string(
        DbBackend::Postgres,
        "SELECT 1 AS found FROM pg_constraint WHERE conname = 'fk_events_organizer_id'",
    ))
    .await
    .unwrap()
    .is_some()
}

#[tokio::test]
async fn events_accept_an_organizer_that_is_not_a_partner() {
    use sea_orm::ConnectionTrait;
    let db = TestDb::new().await;

    assert!(!organizer_fk_exists(&db.conn).await);
    db.conn
        .execute_unprepared(&format!(
            "INSERT INTO events (id, organizer_id, name, status, version, created_at, updated_at) \
             VALUES ('{}', '{}', 'Event', 'Draft', 1, now(), now())",
            Uuid::new_v4(),
            Uuid::new_v4()
        ))
        .await
        .expect("an event whose organizer is not in partners is stored");
}

#[tokio::test]
async fn rolling_back_the_migration_restores_the_organizer_key() {
    use eventManagement_api::migration::{Migrator, MigratorTrait};
    let db = TestDb::new().await;

    Migrator::down(&db.conn, Some(2)).await.unwrap();
    assert!(organizer_fk_exists(&db.conn).await);
}
