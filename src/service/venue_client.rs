//! Venue Service client (C2; contract, "Venue Service"). Reads a venue and its
//! latest seat map with the organizer's own bearer token, through `Resilience`
//! (ADR-008). Every failure is a `422` the organizer can fix, or a `503`; never `500`.
//!
//! Each attempt, retries included, runs in a client span, sends that span's W3C
//! trace context, so Venue Service can continue the trace, and is logged as
//! `venue call started` and `venue call finished` (ADR-012).

use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use reqwest::{
    StatusCode,
    header::{HeaderMap, HeaderName, HeaderValue, RETRY_AFTER},
};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use tracing::field::Empty;
use tracing::{Instrument, Span, error, info, info_span, warn};
use tracing_opentelemetry::OpenTelemetrySpanExt;
use uuid::Uuid;

use crate::core::error::AppError;
use crate::service::resilience::{Outcome, Resilience};
use crate::telemetry;

/// `peer.service` of the client spans: the node Tempo's service graph draws.
const PEER_SERVICE: &str = "venue-service";
/// URL templates: the span names and `url.template`, without ids or queries.
const VENUE_TEMPLATE: &str = "/venues/{id}";
const MAP_TEMPLATE: &str = "/venues/{id}/map";

/// A zone of a seat map.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct MapZone {
    /// Zone id in the map (`^[A-Za-z0-9_-]{1,64}$`), stable across map versions.
    pub id: String,
    pub name: String,
}

/// The zones of one seat map version. Seats are not kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeatMap {
    pub version: i32,
    pub zones: Vec<MapZone>,
}

#[async_trait]
pub trait VenueClient: Send + Sync {
    /// The venue's latest seat map, read with the organizer's `token`. An unknown
    /// venue or a venue without a map is `422`; Venue Service unable to answer is `503`.
    async fn latest_map(&self, venue_id: Uuid, token: &str) -> Result<SeatMap, AppError>;
}

#[derive(Deserialize)]
struct VenueResponse {
    #[serde(rename = "latestMapVersion")]
    latest_map_version: i32,
}

/// Only what Event Service needs; `stage`, `seats` and outlines are skipped.
#[derive(Deserialize)]
struct MapResponse {
    version: i32,
    zones: Vec<MapZone>,
}

/// Calls Venue Service over HTTP.
pub struct HttpVenueClient {
    base_url: String,
    /// `server.address` and `server.port` of the client spans, from the base URL.
    server_address: Option<String>,
    server_port: Option<u16>,
    /// `VENUE_SERVICE_TIMEOUT_MS`: the limit for one attempt.
    timeout: Duration,
    client: reqwest::Client,
    resilience: Resilience,
}

/// One `GET` to Venue Service.
struct Call<'a> {
    url: &'a str,
    /// `VENUE_TEMPLATE` or `MAP_TEMPLATE`.
    template: &'static str,
    venue_id: Uuid,
    /// The `422` message of a `404`.
    not_found: &'a str,
}

/// What one attempt produced: the outcome for `Resilience`, and what the span
/// records about it.
struct Attempt<T> {
    outcome: Outcome<T>,
    /// The status Venue Service answered, if it did.
    status: Option<u16>,
    /// Why the attempt got no usable answer: `timeout`, `connection`, `request`
    /// or `invalid_body`.
    error: Option<&'static str>,
}

impl<T> Attempt<T> {
    fn answered(status: StatusCode, outcome: Outcome<T>) -> Self {
        Attempt {
            outcome,
            status: Some(status.as_u16()),
            error: None,
        }
    }

    /// Retried or failed: the span gets an error status and the line is `WARN`.
    fn is_fault(&self) -> bool {
        matches!(
            self.outcome,
            Outcome::Transient { .. } | Outcome::Failure(_)
        )
    }

    /// The `outcome` field of `venue call finished`.
    fn outcome_name(&self) -> &'static str {
        match self.outcome {
            Outcome::Success(_) => "success",
            Outcome::Rejected(_) => "rejected",
            Outcome::Transient { .. } => "transient",
            Outcome::Failure(_) => "failure",
        }
    }
}

/// `venue call finished`: `INFO` for `success` and `rejected`, `WARN` for
/// `transient` and `failure`. Never the token, the full URL, headers or bodies.
fn log_finished<T>(
    attempt: &Attempt<T>,
    number: u32,
    template: &'static str,
    venue_id: Uuid,
    duration_ms: u64,
) {
    let outcome = attempt.outcome_name();
    let (status, error) = (attempt.status, attempt.error);
    if attempt.is_fault() {
        warn!(
            attempt = number,
            url_template = template,
            venue_id = %venue_id,
            status,
            error,
            outcome,
            duration_ms,
            "venue call finished"
        );
    } else {
        info!(
            attempt = number,
            url_template = template,
            venue_id = %venue_id,
            status,
            error,
            outcome,
            duration_ms,
            "venue call finished"
        );
    }
}

/// The `error` kind of a request or body that failed in `reqwest`.
fn error_kind(err: &reqwest::Error) -> &'static str {
    if err.is_timeout() {
        "timeout"
    } else if err.is_connect() {
        "connection"
    } else {
        "request"
    }
}

fn no_seat_map_message(venue_id: Uuid) -> String {
    format!("Venue {venue_id} has no seat map yet, so it cannot host events")
}

fn no_seat_map(venue_id: Uuid) -> AppError {
    AppError::UnprocessableEntity(no_seat_map_message(venue_id))
}

fn unavailable() -> AppError {
    AppError::service_unavailable("Venue Service is unavailable, try again later")
}

/// `Retry-After` in whole seconds, when Venue Service sent one.
fn retry_after(response: &reqwest::Response) -> Option<Duration> {
    response
        .headers()
        .get(RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()
        .map(Duration::from_secs)
}

/// W3C trace headers of `span` as an HTTP `HeaderMap`, omitting empty `tracestate`.
fn trace_header_map(span: &Span) -> HeaderMap {
    let mut headers = HeaderMap::new();
    for (name, value) in telemetry::trace_headers(&span.context()) {
        if let (Ok(name), Ok(value)) = (
            HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_str(&value),
        ) {
            headers.insert(name, value);
        }
    }
    headers
}

impl HttpVenueClient {
    /// `timeout` is `VENUE_SERVICE_TIMEOUT_MS`, per attempt (ADR-008).
    pub fn new(base_url: String, timeout: Duration, resilience: Resilience) -> Self {
        let parsed = reqwest::Url::parse(&base_url).ok();
        Self {
            server_address: parsed
                .as_ref()
                .and_then(|url| url.host_str().map(str::to_owned)),
            server_port: parsed
                .as_ref()
                .and_then(reqwest::Url::port_or_known_default),
            base_url: base_url.trim_end_matches('/').to_string(),
            timeout,
            client: reqwest::Client::new(),
            resilience,
        }
    }

    /// One `GET` through the retries and the breaker. A `404` is a `422` with the
    /// message `call.not_found`. Each attempt runs in its own client span.
    async fn get<T: DeserializeOwned>(&self, call: Call<'_>, token: &str) -> Result<T, AppError> {
        let attempts = AtomicU32::new(0);
        self.resilience
            .call(self.timeout, |timeout| {
                let number = attempts.fetch_add(1, Ordering::Relaxed) + 1;
                let span = self.attempt_span(&call, number);

                // The attempt span's context, so Venue Service's span becomes its child.
                let headers = trace_header_map(&span);
                let request = self
                    .client
                    .get(call.url)
                    .headers(headers)
                    .bearer_auth(token)
                    .timeout(timeout);

                let (url, template, venue_id, not_found) =
                    (call.url, call.template, call.venue_id, call.not_found);
                async move {
                    info!(
                        attempt = number,
                        url_template = template,
                        venue_id = %venue_id,
                        "venue call started"
                    );
                    let started = Instant::now();
                    let attempt = Self::attempt::<T>(request, url, not_found).await;
                    let duration_ms =
                        u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                    log_finished(&attempt, number, template, venue_id, duration_ms);

                    let span = Span::current();
                    if let Some(status) = attempt.status {
                        span.record("http.response.status_code", i64::from(status));
                    }
                    if let Some(error) = attempt.error {
                        span.record("error.type", error);
                    }
                    if attempt.is_fault() {
                        span.record("otel.status_code", "error");
                    }
                    attempt.outcome
                }
                .instrument(span)
            })
            .await
    }

    /// The client span of attempt `number` (1 for the first). Integers are `i64`
    /// so they are exported as integers.
    fn attempt_span(&self, call: &Call<'_>, number: u32) -> Span {
        let span = info_span!(
            "venue call",
            otel.name = %format!("GET {}", call.template),
            otel.kind = "client",
            http.request.method = "GET",
            url.template = call.template,
            server.address = self.server_address.as_deref(),
            server.port = self.server_port.map(i64::from),
            peer.service = PEER_SERVICE,
            http.request.resend_count = Empty,
            http.response.status_code = Empty,
            "error.type" = Empty,
            otel.status_code = Empty,
        );
        if number > 1 {
            span.record("http.request.resend_count", i64::from(number - 1));
        }
        span
    }

    /// Sends one attempt and maps Venue Service's answer (contract, ADR-008).
    async fn attempt<T: DeserializeOwned>(
        request: reqwest::RequestBuilder,
        url: &str,
        not_found: &str,
    ) -> Attempt<T> {
        let response = match request.send().await {
            Ok(response) => response,
            Err(err) => {
                return Attempt {
                    outcome: Outcome::Transient { retry_after: None },
                    status: None,
                    error: Some(error_kind(&err)),
                };
            }
        };
        let status = response.status();
        match status {
            StatusCode::OK => match response.json::<T>().await {
                Ok(body) => Attempt::answered(status, Outcome::Success(body)),
                Err(err) if err.is_timeout() => Attempt {
                    outcome: Outcome::Transient { retry_after: None },
                    status: Some(status.as_u16()),
                    error: Some("timeout"),
                },
                Err(err) => {
                    error!("Venue Service sent an unreadable body: {err}");
                    Attempt {
                        outcome: Outcome::Failure(unavailable()),
                        status: Some(status.as_u16()),
                        error: Some("invalid_body"),
                    }
                }
            },
            StatusCode::NOT_FOUND => Attempt::answered(
                status,
                Outcome::Rejected(AppError::UnprocessableEntity(not_found.to_string())),
            ),
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                // Event Service already verified this token with the same
                // secret: the two services disagree (ADR-008).
                error!(
                    "Venue Service rejected a verified organizer token ({status}); \
                     check JWT_SECRET and role names"
                );
                Attempt::answered(status, Outcome::Rejected(unavailable()))
            }
            StatusCode::TOO_MANY_REQUESTS
            | StatusCode::BAD_GATEWAY
            | StatusCode::SERVICE_UNAVAILABLE
            | StatusCode::GATEWAY_TIMEOUT => Attempt::answered(
                status,
                Outcome::Transient {
                    retry_after: retry_after(&response),
                },
            ),
            status if status.is_server_error() => {
                Attempt::answered(status, Outcome::Failure(unavailable()))
            }
            status => {
                error!("Venue Service answered {status} to {url}");
                Attempt::answered(status, Outcome::Rejected(unavailable()))
            }
        }
    }
}

#[async_trait]
impl VenueClient for HttpVenueClient {
    async fn latest_map(&self, venue_id: Uuid, token: &str) -> Result<SeatMap, AppError> {
        let url = format!("{}/venues/{venue_id}", self.base_url);
        let not_found = format!("Venue {venue_id} does not exist");
        let venue: VenueResponse = self
            .get(
                Call {
                    url: &url,
                    template: VENUE_TEMPLATE,
                    venue_id,
                    not_found: &not_found,
                },
                token,
            )
            .await?;
        if venue.latest_map_version < 1 {
            return Err(no_seat_map(venue_id));
        }

        // The version just read, not "latest", so both reads agree even if the
        // owner saves a new map in between.
        let url = format!(
            "{}/venues/{venue_id}/map?version={}",
            self.base_url, venue.latest_map_version
        );
        let not_found = no_seat_map_message(venue_id);
        let map: MapResponse = self
            .get(
                Call {
                    url: &url,
                    template: MAP_TEMPLATE,
                    venue_id,
                    not_found: &not_found,
                },
                token,
            )
            .await?;
        Ok(SeatMap {
            version: map.version,
            zones: map.zones,
        })
    }
}
