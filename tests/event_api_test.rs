//! Event read endpoints through the real router on a real database (ADR-011).

mod common;

use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode, header},
    response::Response,
};
use tower::ServiceExt;

use common::db::TestDb;

fn get(uri: &str) -> Request<Body> {
    Request::builder().uri(uri).body(Body::empty()).unwrap()
}

async fn json(response: Response) -> serde_json::Value {
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    serde_json::from_slice(&body).unwrap()
}

async fn assert_json_400(response: Response) {
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
    assert!(json(response).await["error"].is_string());
}

// ==================== Documentation ====================

#[tokio::test]
async fn test_http_openapi_spec_is_public() {
    let db = TestDb::new().await;
    let response = common::app(&db.conn)
        .oneshot(get("/api-docs/openapi.json"))
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
    let spec = json(response).await;
    assert!(spec["paths"]["/health"]["get"].is_object());
    assert!(spec["paths"]["/api/v1/events"]["get"].is_object());
    assert!(spec["paths"]["/api/v1/events/{id}"]["get"].is_object());
    assert_eq!(
        spec["paths"]["/api/v1/events/mine"]["get"]["security"][0]["bearer_auth"],
        serde_json::json!([])
    );
    assert_eq!(
        spec["components"]["securitySchemes"]["bearer_auth"]["scheme"],
        "bearer"
    );
}

#[tokio::test]
async fn test_http_swagger_ui_and_assets_are_public() {
    let db = TestDb::new().await;
    let app = common::app(&db.conn);
    for (path, expected_content) in [
        ("/swagger-ui/", "Swagger UI"),
        (
            "/swagger-ui/swagger-initializer.js",
            "/api-docs/openapi.json",
        ),
        ("/swagger-ui/swagger-ui.css", ".swagger-ui"),
        ("/swagger-ui/swagger-ui-bundle.js", "SwaggerUIBundle"),
    ] {
        let response = app.clone().oneshot(get(path)).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        assert!(
            String::from_utf8(body.to_vec())
                .unwrap()
                .contains(expected_content),
            "{path}"
        );
    }
}

// ==================== Malformed requests (ADR-010) ====================

#[tokio::test]
async fn test_http_get_event_by_id_400_bad_uuid() {
    let db = TestDb::new().await;
    let response = common::app(&db.conn)
        .oneshot(get("/api/v1/events/not-a-valid-uuid"))
        .await
        .unwrap();
    assert_json_400(response).await;
}

#[tokio::test]
async fn test_http_malformed_query_value_is_json_400() {
    let db = TestDb::new().await;
    let response = common::app(&db.conn)
        .oneshot(get("/api/v1/events?page=abc"))
        .await
        .unwrap();
    assert_json_400(response).await;
}
