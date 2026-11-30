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
async fn role_in_another_case_is_accepted() {
    let db = TestDb::new().await;
    let token = token_with_role(Uuid::new_v4(), "organizer");
    let response = common::app(&db.conn)
        .oneshot(get_request(MINE, Some(&bearer(&token))))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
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
    assert_same_as_anonymous(&common::app(&db.conn), "/api/v1/events", StatusCode::OK).await;
}

#[tokio::test]
async fn invalid_token_on_an_event_read_is_anonymous() {
    let db = TestDb::new().await;
    let uri = format!("/api/v1/events/{}", Uuid::new_v4());
    assert_same_as_anonymous(&common::app(&db.conn), &uri, StatusCode::NOT_FOUND).await;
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
