//! A stub Venue Service for tests: serves the recorded responses in
//! `tests/fixtures/venue/`, can answer scripted failures, and logs what it receives.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use serde_json::{Value, json};
use uuid::Uuid;

use eventManagement_api::config::{BreakerConfig, RetryConfig};
use eventManagement_api::service::{HttpVenueClient, resilience::Resilience};

const VENUE_FIXTURE: &str = include_str!("../fixtures/venue/venue.json");
const MAP_FIXTURE: &str = include_str!("../fixtures/venue/map-v1.json");

/// Zones of `map-v1.json`, as (id, name).
pub const FIXTURE_ZONES: [(&str, &str); 3] = [
    ("z-floor", "Floor"),
    ("z-balcony", "Balcony"),
    ("z-box", "Box L"),
];

/// An answer the stub gives instead of the recorded one.
#[derive(Debug, Clone, Copy)]
pub struct Scripted {
    pub status: u16,
    pub retry_after: Option<u64>,
    pub delay: Duration,
}

impl Scripted {
    pub fn status(status: u16) -> Self {
        Scripted {
            status,
            retry_after: None,
            delay: Duration::ZERO,
        }
    }

    pub fn with_retry_after(mut self, seconds: u64) -> Self {
        self.retry_after = Some(seconds);
        self
    }

    pub fn with_delay(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }
}

/// A request the stub received.
#[derive(Debug, Clone)]
pub struct Received {
    pub path: String,
    pub authorization: Option<String>,
    /// W3C trace context the client sent (ADR-012).
    pub traceparent: Option<String>,
    pub tracestate: Option<String>,
}

/// The parts of a `traceparent` header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraceParent {
    pub trace_id: String,
    pub span_id: String,
    pub flags: String,
}

impl Received {
    /// The parsed `traceparent`. Panics when it is missing or malformed.
    pub fn trace_parent(&self) -> TraceParent {
        let header = self
            .traceparent
            .as_deref()
            .unwrap_or_else(|| panic!("no traceparent on {}", self.path));
        let parts: Vec<&str> = header.split('-').collect();
        assert_eq!(parts.len(), 4, "malformed traceparent {header:?}");
        assert_eq!(parts[0], "00", "{header:?}");
        TraceParent {
            trace_id: parts[1].to_string(),
            span_id: parts[2].to_string(),
            flags: parts[3].to_string(),
        }
    }
}

#[derive(Default)]
struct StubState {
    venues: Mutex<HashMap<Uuid, i32>>,
    maps: Mutex<HashMap<(Uuid, i32), Value>>,
    scripted: Mutex<VecDeque<Scripted>>,
    received: Mutex<Vec<Received>>,
}

/// A running stub Venue Service.
pub struct VenueStub {
    pub url: String,
    state: Arc<StubState>,
}

/// A map body: the fixture's stage and seats with these zones, as `MapVersion`.
pub fn map_with_zones(venue_id: Uuid, version: i32, zones: &[(&str, &str)]) -> Value {
    let mut map: Value = serde_json::from_str(MAP_FIXTURE).unwrap();
    map["venueId"] = json!(venue_id);
    map["version"] = json!(version);
    map["zones"] = Value::Array(
        zones
            .iter()
            .map(|(id, name)| json!({"id": id, "name": name, "outline": []}))
            .collect(),
    );
    map
}

/// A map with `zone_count` zones and `seat_count` seats, as large as Venue Service allows.
pub fn large_map(venue_id: Uuid, zone_count: usize, seat_count: usize) -> Value {
    let zones: Vec<Value> = (0..zone_count)
        .map(|i| {
            json!({"id": format!("z-{i}"), "name": format!("Zone {i}"), "outline": [
                {"x": 0.1, "y": 0.1}, {"x": 0.2, "y": 0.1}, {"x": 0.2, "y": 0.2}, {"x": 0.1, "y": 0.2}
            ]})
        })
        .collect();
    let seats: Vec<Value> = (0..seat_count)
        .map(|i| {
            json!({
                "id": format!("s-{i}"),
                "label": format!("{}", i % 100 + 1),
                "row": format!("R{}", i / 100),
                "zone": format!("z-{}", i % zone_count),
                "position": {"x": 0.123456, "y": 0.654321}
            })
        })
        .collect();
    json!({
        "venueId": venue_id,
        "version": 1,
        "createdAt": "2026-11-18T10:00:00.000Z",
        "stage": {"label": "Main stage", "outline": []},
        "zones": zones,
        "seats": seats
    })
}

impl VenueStub {
    pub async fn start() -> Self {
        let state = Arc::new(StubState::default());
        let app = Router::new()
            .route("/venues/:id", get(venue))
            .route("/venues/:id/map", get(map))
            .with_state(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        VenueStub { url, state }
    }

    /// A venue whose latest map is `latest_map_version` (`0` for none).
    pub fn add_venue(&self, venue_id: Uuid, latest_map_version: i32) {
        self.state
            .venues
            .lock()
            .unwrap()
            .insert(venue_id, latest_map_version);
    }

    /// A map version of a venue, as served by `GET /venues/{id}/map?version=N`.
    pub fn add_map(&self, venue_id: Uuid, version: i32, body: Value) {
        self.state
            .maps
            .lock()
            .unwrap()
            .insert((venue_id, version), body);
    }

    /// A venue with the recorded map as version 1.
    pub fn add_fixture_venue(&self, venue_id: Uuid) {
        self.add_venue(venue_id, 1);
        self.add_map(venue_id, 1, map_with_zones(venue_id, 1, &FIXTURE_ZONES));
    }

    /// Answers the next requests, in order, with these instead of the recorded ones.
    pub fn script(&self, answers: &[Scripted]) {
        self.state.scripted.lock().unwrap().extend(answers);
    }

    pub fn received(&self) -> Vec<Received> {
        self.state.received.lock().unwrap().clone()
    }

    /// A client on this stub with these retry and breaker settings.
    pub fn client(
        &self,
        timeout: Duration,
        retry: RetryConfig,
        breaker: BreakerConfig,
    ) -> HttpVenueClient {
        HttpVenueClient::new(
            self.url.clone(),
            timeout,
            Resilience::new("venue-service", retry, breaker),
        )
    }
}

/// Fast retries and a breaker that stays closed during one test.
pub fn test_retry() -> RetryConfig {
    RetryConfig {
        max_attempts: 3,
        base_delay: Duration::from_millis(1),
        max_delay: Duration::from_millis(5),
    }
}

pub fn test_breaker() -> BreakerConfig {
    BreakerConfig {
        failure_threshold: 50,
        open_duration: Duration::from_secs(30),
    }
}

/// Logs the request and answers the next scripted response, if any.
async fn scripted_or_log(state: &StubState, path: String, headers: &HeaderMap) -> Option<Response> {
    let header_value = |name: &str| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
    };
    state.received.lock().unwrap().push(Received {
        path,
        authorization: header_value(header::AUTHORIZATION.as_str()),
        traceparent: header_value("traceparent"),
        tracestate: header_value("tracestate"),
    });
    let next = state.scripted.lock().unwrap().pop_front();
    let scripted = next?;
    tokio::time::sleep(scripted.delay).await;
    let status = StatusCode::from_u16(scripted.status).unwrap();
    let mut response = (status, Json(json!({"error": "scripted"}))).into_response();
    if let Some(seconds) = scripted.retry_after {
        response
            .headers_mut()
            .insert(header::RETRY_AFTER, seconds.into());
    }
    Some(response)
}

async fn venue(
    State(state): State<Arc<StubState>>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> Response {
    if let Some(response) = scripted_or_log(&state, format!("/venues/{id}"), &headers).await {
        return response;
    }
    let latest = state.venues.lock().unwrap().get(&id).copied();
    match latest {
        Some(latest) => {
            let mut body: Value = serde_json::from_str(VENUE_FIXTURE).unwrap();
            body["id"] = json!(id);
            body["latestMapVersion"] = json!(latest);
            Json(body).into_response()
        }
        None => (
            StatusCode::NOT_FOUND,
            Json(json!({"error": format!("Venue \"{id}\" not found")})),
        )
            .into_response(),
    }
}

async fn map(
    State(state): State<Arc<StubState>>,
    Path(id): Path<Uuid>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    let path = match query.get("version") {
        Some(version) => format!("/venues/{id}/map?version={version}"),
        None => format!("/venues/{id}/map"),
    };
    if let Some(response) = scripted_or_log(&state, path, &headers).await {
        return response;
    }
    let latest = state.venues.lock().unwrap().get(&id).copied();
    let version = query
        .get("version")
        .and_then(|v| v.parse::<i32>().ok())
        .or(latest);
    let body = version.and_then(|version| state.maps.lock().unwrap().get(&(id, version)).cloned());
    match body {
        Some(body) => Json(body).into_response(),
        None => (
            StatusCode::NOT_FOUND,
            Json(json!({"error": "Venue not found, venue without map, or unknown version"})),
        )
            .into_response(),
    }
}
