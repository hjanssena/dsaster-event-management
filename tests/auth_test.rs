//! Authentication through the real router, the real `HS256` verifier and a real
//! database (ADR-007, ADR-011). One test per scenario of the `authentication` spec.
//! `GET /api/v1/events/mine` is the organizer endpoint; `GET /api/v1/events` and
//! `GET /api/v1/events/{id}` are the public ones.

mod common;

use std::sync::Arc;

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode},
    response::Response,
    routing::get,
};
use tower::ServiceExt;
use uuid::Uuid;

use eventManagement_api::{
    api::{self, auth::MaybeAuthenticated},
    config::{AppConfig, HttpConfig},
    service::{Hs256TokenVerifier, TokenVerifier},
};

use common::auth::{
    ORGANIZER_ID, TEST_JWT_SECRET, bearer, expired_token, organizer_bearer, organizer_token,
    rejected_tokens, token_with_role, venue_owner_bearer, wrong_secret_token,
};
use common::db::TestDb;
use common::fixtures::{draft, insert, published, scheduled};

/// The organizer endpoints that change an existing event, as (method, path suffix, body).
fn changes() -> Vec<(&'static str, &'static str, serde_json::Value)> {
    let now = common::fixtures::now();
    vec![
        ("PATCH", "", serde_json::json!({"description": "Changed"})),
        (
            "PUT",
            "/sales-window",
            serde_json::json!({
                "starts_at": (now + common::fixtures::days(1)).to_rfc3339(),
                "ends_at": (now + common::fixtures::days(2)).to_rfc3339()
            }),
        ),
        ("POST", "/schedule", serde_json::Value::Null),
        (
            "PUT",
            "/venue",
            serde_json::json!({"venue_id": Uuid::new_v4(), "zones": []}),
        ),
    ]
}

const MINE: &str = "/api/v1/events/mine";

fn get_request(uri: &str, authorization: Option<&str>) -> Request<Body> {
    let mut builder = Request::builder().uri(uri);
    if let Some(value) = authorization {
        builder = builder.header("authorization", value);
    }
    builder.body(Body::empty()).unwrap()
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
async fn valid_organizer_token_lists_own_events() {
    let db = TestDb::new().await;
    let response = common::app(&db.conn)
        .oneshot(get_request(MINE, Some(&organizer_bearer(ORGANIZER_ID))))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(body_json(response).await["items"].is_array());
}

#[tokio::test]
async fn mine_without_a_bearer_token_is_401() {
    let db = TestDb::new().await;
    let app = common::app(&db.conn);
    for (case, authorization) in missing_token_headers() {
        let response = app
            .clone()
            .oneshot(get_request(MINE, authorization.as_deref()))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{case}");
        assert_eq!(
            body_json(response).await["error"],
            "Missing bearer token",
            "{case}"
        );
    }
}

#[tokio::test]
async fn mine_with_a_rejected_token_is_401() {
    let db = TestDb::new().await;
    let app = common::app(&db.conn);
    for (case, token) in rejected_tokens() {
        let response = app
            .clone()
            .oneshot(get_request(MINE, Some(&bearer(&token))))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{case}");
        assert_eq!(
            body_json(response).await["error"],
            "Invalid or expired token",
            "{case}"
        );
    }
}

// --- No mock tokens in any environment ---------------------------------------

#[tokio::test]
async fn mock_token_is_401() {
    let db = TestDb::new().await;
    let response = common::app(&db.conn)
        .oneshot(get_request(
            MINE,
            Some(&format!("Bearer mock:{ORGANIZER_ID}")),
        ))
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

    let db = TestDb::new().await;
    let mut state = common::state_with(db.conn.clone(), common::PAGINATION);
    let verifier: Arc<dyn TokenVerifier> =
        Arc::new(Hs256TokenVerifier::new(&config.auth.jwt_secret));
    state.token_verifier = verifier;
    let app = api::build_router(
        state,
        &HttpConfig {
            request_timeout: std::time::Duration::from_secs(10),
            retry_after_seconds: 2,
            public_base_path: String::new(),
        },
    );

    let response = app
        .oneshot(get_request(
            MINE,
            Some(&format!("Bearer mock:{ORGANIZER_ID}")),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

// --- Tokens are verified locally ---------------------------------------------

#[tokio::test]
async fn caller_unknown_to_event_service_is_accepted() {
    // A subject never seen before, and no Auth Service anywhere in this test.
    let db = TestDb::new().await;
    let response = common::app(&db.conn)
        .oneshot(get_request(MINE, Some(&organizer_bearer(Uuid::new_v4()))))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
}

// --- Caller identity comes only from the token -----------------------------------

#[tokio::test]
async fn own_list_belongs_to_the_token_subject() {
    let db = TestDb::new().await;
    let other = Uuid::new_v4();
    let mine = insert(&db.conn, draft(ORGANIZER_ID)).await;
    insert(&db.conn, draft(other)).await;

    let response = common::app(&db.conn)
        .oneshot(get_request(
            &format!("{MINE}?organizer_id={other}"),
            Some(&organizer_bearer(ORGANIZER_ID)),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let page = body_json(response).await;
    assert_eq!(page["total_items"], 1);
    assert_eq!(page["items"][0]["id"], mine.id.to_string());
}

#[tokio::test]
async fn created_event_belongs_to_the_token_subject() {
    let db = TestDb::new().await;
    let sub = Uuid::new_v4();
    let (status, body) = common::send(
        &common::app(&db.conn),
        common::create_request(&organizer_bearer(sub), &serde_json::json!({"name": "Mine"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(body["organizer_id"], sub.to_string());
}

// --- Organizer role required ---------------------------------------------------

#[tokio::test]
async fn venue_owner_token_is_403_on_mine() {
    let db = TestDb::new().await;
    let response = common::app(&db.conn)
        .oneshot(get_request(MINE, Some(&venue_owner_bearer())))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn venue_owner_cannot_create() {
    let db = TestDb::new().await;
    let (status, _) = common::send(
        &common::app(&db.conn),
        common::create_request(
            &venue_owner_bearer(),
            &serde_json::json!({"name": "Theirs"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(common::event_count(&db.conn).await, 0);
}

#[tokio::test]
async fn venue_owner_cannot_change_events() {
    let db = TestDb::new().await;
    let app = common::app(&db.conn);
    let event = insert(&db.conn, scheduled(ORGANIZER_ID)).await;
    for (method, suffix, body) in changes() {
        let (status, _) = common::send(
            &app,
            common::json_request(
                method,
                &format!("/api/v1/events/{}{suffix}", event.id),
                Some(&venue_owner_bearer()),
                None,
                &body,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {suffix}");
    }
}

#[tokio::test]
async fn role_in_another_case_is_accepted() {
    let db = TestDb::new().await;
    let token = token_with_role(Uuid::new_v4(), "organizer");
    let response = common::app(&db.conn)
        .oneshot(get_request(MINE, Some(&bearer(&token))))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
}

// --- Other organizers' events are hidden ----------------------------------------

#[tokio::test]
async fn reading_another_organizers_unpublished_event_is_404_like_a_missing_one() {
    let db = TestDb::new().await;
    let app = common::app(&db.conn);
    let token = organizer_bearer(ORGANIZER_ID);

    for theirs in [draft(Uuid::new_v4()), scheduled(Uuid::new_v4())] {
        let theirs = insert(&db.conn, theirs).await;
        let foreign = app
            .clone()
            .oneshot(get_request(
                &format!("/api/v1/events/{}", theirs.id),
                Some(&token),
            ))
            .await
            .unwrap();
        assert_eq!(foreign.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            body_json(foreign).await["error"],
            format!("Event with ID {} not found", theirs.id)
        );
    }

    let missing_id = Uuid::new_v4();
    let missing = app
        .oneshot(get_request(
            &format!("/api/v1/events/{missing_id}"),
            Some(&token),
        ))
        .await
        .unwrap();
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        body_json(missing).await["error"],
        format!("Event with ID {missing_id} not found")
    );
}

#[tokio::test]
async fn changing_another_organizers_event_is_404_like_a_missing_one() {
    let db = TestDb::new().await;
    let app = common::app(&db.conn);
    let theirs = insert(&db.conn, scheduled(Uuid::new_v4())).await;
    for (method, suffix, body) in changes() {
        for id in [theirs.id, Uuid::new_v4()] {
            let (status, response) = common::send(
                &app,
                common::json_request(
                    method,
                    &format!("/api/v1/events/{id}{suffix}"),
                    Some(&organizer_bearer(ORGANIZER_ID)),
                    None,
                    &body,
                ),
            )
            .await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{method} {suffix}");
            assert_eq!(response["error"], format!("Event with ID {id} not found"));
        }
    }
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

async fn assert_same_as_anonymous(app: &Router, uri: &str, expected_status: StatusCode) {
    let anonymous =
        status_and_body(app.clone().oneshot(get_request(uri, None)).await.unwrap()).await;
    assert_eq!(anonymous.0, expected_status, "{uri}");
    for authorization in bad_tokens_for_public_endpoints() {
        let with_token = status_and_body(
            app.clone()
                .oneshot(get_request(uri, Some(&authorization)))
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(with_token, anonymous, "{uri} {authorization}");
    }
}

#[tokio::test]
async fn invalid_token_on_the_public_list_is_anonymous() {
    let db = TestDb::new().await;
    insert(&db.conn, published(ORGANIZER_ID, 20)).await;
    insert(&db.conn, draft(ORGANIZER_ID)).await;
    assert_same_as_anonymous(&common::app(&db.conn), "/api/v1/events", StatusCode::OK).await;
}

#[tokio::test]
async fn invalid_token_on_an_event_read_is_anonymous() {
    let db = TestDb::new().await;
    let app = common::app(&db.conn);
    let shown = insert(&db.conn, published(ORGANIZER_ID, 20)).await;
    let hidden = insert(&db.conn, draft(ORGANIZER_ID)).await;
    assert_same_as_anonymous(
        &app,
        &format!("/api/v1/events/{}", shown.id),
        StatusCode::OK,
    )
    .await;
    assert_same_as_anonymous(
        &app,
        &format!("/api/v1/events/{}", hidden.id),
        StatusCode::NOT_FOUND,
    )
    .await;
}

async fn whoami(MaybeAuthenticated(caller): MaybeAuthenticated) -> String {
    match caller {
        Some(identity) => format!("{} {}", identity.id, identity.role),
        None => "anonymous".to_string(),
    }
}

#[tokio::test]
async fn optional_authentication_identifies_valid_callers_only() {
    let db = TestDb::new().await;
    let app = Router::new()
        .route("/whoami", get(whoami))
        .with_state(common::state_with(db.conn.clone(), common::PAGINATION));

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
