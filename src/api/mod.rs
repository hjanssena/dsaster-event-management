pub mod auth;
pub mod event_api;
pub mod extract;
pub mod health_api;
pub mod middleware;
pub mod request_trace;

use axum::{Router, routing::get};
use tower_http::cors::CorsLayer;

use crate::AppState;
use crate::config::HttpConfig;
use crate::openapi;

/// The service's router with its middleware. `main.rs` and the tests both use it,
/// so the tests exercise the same request guard, request logs and CORS as production.
pub fn build_router(state: AppState, http: &HttpConfig) -> Router {
    let routes = Router::new()
        .merge(openapi::swagger_ui(&http.public_base_path))
        .route("/health", get(health_api::health_check))
        .nest("/api/v1/events", event_api::routes())
        .nest("/events", event_api::routes()) // Compatibility alias: no new routes here
        .with_state(state);

    layers(routes, http)
}

/// Serves `router` on `listener` until `shutdown` completes. Then it stops
/// accepting connections, lets every request in progress finish (each is still
/// cut at `HTTP_REQUEST_TIMEOUT_MS` by the request guard) and returns.
pub async fn serve<F>(
    listener: tokio::net::TcpListener,
    router: Router,
    shutdown: F,
) -> std::io::Result<()>
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    axum::serve(listener, router)
        .with_graceful_shutdown(shutdown)
        .await
}

/// The service's middleware around `router`, innermost first: the request
/// guard (timeout, `Retry-After`), the server span and request logs, then CORS.
/// Layers added later wrap earlier ones, so the request logs see the guard's
/// `503` on a timeout, and CORS wraps everything. Tests use it to wrap
/// test-only routes in exactly the production stack.
pub fn layers<S>(router: Router<S>, http: &HttpConfig) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    middleware::apply(router, http)
        .layer(axum::middleware::from_fn(request_trace::request_trace))
        .layer(CorsLayer::permissive())
}
