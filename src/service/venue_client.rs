//! Venue Service client (C2; contract, "Venue Service"). Reads a venue and its
//! latest seat map with the organizer's own bearer token, through `Resilience`
//! (ADR-008). Every failure is a `422` the organizer can fix, or a `503`; never `500`.

use std::time::Duration;

use async_trait::async_trait;
use reqwest::{StatusCode, header::RETRY_AFTER};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use tracing::{error, warn};
use uuid::Uuid;

use crate::core::error::AppError;
use crate::service::resilience::{Outcome, Resilience};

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
    /// `VENUE_SERVICE_TIMEOUT_MS`: the limit for one attempt.
    timeout: Duration,
    client: reqwest::Client,
    resilience: Resilience,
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

impl HttpVenueClient {
    /// `timeout` is `VENUE_SERVICE_TIMEOUT_MS`, per attempt (ADR-008).
    pub fn new(base_url: String, timeout: Duration, resilience: Resilience) -> Self {
        Self {
            base_url: base_url.trim_end_matches('/').to_string(),
            timeout,
            client: reqwest::Client::new(),
            resilience,
        }
    }

    /// One `GET` through the retries and the breaker. A `404` is a `422` with the
    /// message `not_found`.
    async fn get<T: DeserializeOwned>(
        &self,
        url: &str,
        token: &str,
        not_found: &str,
    ) -> Result<T, AppError> {
        self.resilience
            .call(self.timeout, |timeout| {
                let request = self.client.get(url).bearer_auth(token).timeout(timeout);
                async move {
                    let response = match request.send().await {
                        Ok(response) => response,
                        Err(err) => {
                            warn!("Venue Service request failed: {err}");
                            return Outcome::Transient { retry_after: None };
                        }
                    };
                    let status = response.status();
                    match status {
                        StatusCode::OK => match response.json::<T>().await {
                            Ok(body) => Outcome::Success(body),
                            Err(err) if err.is_timeout() => {
                                Outcome::Transient { retry_after: None }
                            }
                            Err(err) => {
                                error!("Venue Service sent an unreadable body: {err}");
                                Outcome::Failure(unavailable())
                            }
                        },
                        StatusCode::NOT_FOUND => {
                            Outcome::Rejected(AppError::UnprocessableEntity(not_found.to_string()))
                        }
                        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                            // Event Service already verified this token with the same
                            // secret: the two services disagree (ADR-008).
                            error!(
                                "Venue Service rejected a verified organizer token ({status}); \
                                 check JWT_SECRET and role names"
                            );
                            Outcome::Rejected(unavailable())
                        }
                        StatusCode::TOO_MANY_REQUESTS
                        | StatusCode::BAD_GATEWAY
                        | StatusCode::SERVICE_UNAVAILABLE
                        | StatusCode::GATEWAY_TIMEOUT => Outcome::Transient {
                            retry_after: retry_after(&response),
                        },
                        status if status.is_server_error() => {
                            warn!("Venue Service answered {status}");
                            Outcome::Failure(unavailable())
                        }
                        status => {
                            error!("Venue Service answered {status} to {url}");
                            Outcome::Rejected(unavailable())
                        }
                    }
                }
            })
            .await
    }
}

#[async_trait]
impl VenueClient for HttpVenueClient {
    async fn latest_map(&self, venue_id: Uuid, token: &str) -> Result<SeatMap, AppError> {
        let venue: VenueResponse = self
            .get(
                &format!("{}/venues/{venue_id}", self.base_url),
                token,
                &format!("Venue {venue_id} does not exist"),
            )
            .await?;
        if venue.latest_map_version < 1 {
            return Err(no_seat_map(venue_id));
        }

        // The version just read, not "latest", so both reads agree even if the
        // owner saves a new map in between.
        let map: MapResponse = self
            .get(
                &format!(
                    "{}/venues/{venue_id}/map?version={}",
                    self.base_url, venue.latest_map_version
                ),
                token,
                &no_seat_map_message(venue_id),
            )
            .await?;
        Ok(SeatMap {
            version: map.version,
            zones: map.zones,
        })
    }
}
