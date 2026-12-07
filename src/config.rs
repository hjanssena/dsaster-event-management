//! Service configuration (ADR-006, ADR-008, ADR-012).
//!
//! This is the only module that reads environment variables. Every duration,
//! size and limit has a documented default and must be a positive integer;
//! Event Service refuses to start otherwise, naming every invalid variable.

use std::env;
use std::fmt;
use std::time::Duration;

/// Complete service configuration, grouped by the component that uses it.
#[derive(Clone, Debug)]
pub struct AppConfig {
    pub database_url: String,
    pub server_addr: String,
    pub auth: AuthConfig,
    pub http: HttpConfig,
    pub db: DbConfig,
    pub pagination: PaginationConfig,
    pub venue: VenueConfig,
    pub retry: RetryConfig,
    pub breaker: BreakerConfig,
    pub publish_job: PublishJobConfig,
    pub outbox: OutboxConfig,
    pub kafka: KafkaConfig,
    pub idempotency: IdempotencyConfig,
    pub log: LogConfig,
    pub trace_export: TraceExportConfig,
    pub metrics_export: MetricsExportConfig,
}

/// Metrics export to an OpenTelemetry collector over OTLP/HTTP (ADR-012).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MetricsExportConfig {
    /// `OTEL_EXPORTER_OTLP_ENDPOINT`: an `http://` URL without a trailing `/`,
    /// such as `http://observability.alloy:4318`. `None` when not set: no
    /// reader and no export. Metrics go to `<endpoint>/v1/metrics`.
    pub endpoint: Option<String>,
    /// `OTEL_SERVICE_NAME`: the `service.name` resource attribute.
    pub service_name: String,
    /// `OTEL_EXPORTER_OTLP_TIMEOUT_MS`: one export attempt, and the longest
    /// wait for the final flush at shutdown.
    pub timeout: Duration,
    /// `OTEL_METRICS_EXPORT_INTERVAL_MS`: wait between two metric exports.
    pub interval: Duration,
}

/// Span export to an OpenTelemetry collector over OTLP/HTTP (ADR-012).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TraceExportConfig {
    /// `OTEL_EXPORTER_OTLP_ENDPOINT`: an `http://` URL without a trailing `/`,
    /// such as `http://observability.alloy:4318`. `None` when not set: no
    /// export. Spans go to `<endpoint>/v1/traces`.
    pub endpoint: Option<String>,
    /// `OTEL_SERVICE_NAME`: the `service.name` resource attribute.
    pub service_name: String,
    /// `OTEL_EXPORTER_OTLP_TIMEOUT_MS`: one export attempt, and the longest
    /// wait for the final flush at shutdown.
    pub timeout: Duration,
    /// `OTEL_TRACES_EXPORT_INTERVAL_MS`: longest wait between two exports.
    pub interval: Duration,
    /// `OTEL_TRACES_EXPORT_MAX_QUEUE_SIZE`: spans waiting for export; new
    /// spans are dropped while it is full.
    pub max_queue_size: usize,
    /// `OTEL_TRACES_EXPORT_BATCH_SIZE`: most spans in one export.
    pub batch_size: usize,
}

/// What the service writes to stdout (ADR-012).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogConfig {
    /// `LOG_FORMAT`: `json` (default) or `text`, without regard to case.
    pub format: LogFormat,
    /// `LOG_LEVEL`: a `tracing` filter directive in the syntax `RUST_LOG` uses,
    /// such as `info` or `warn,eventManagement_api=debug`. Already validated.
    pub level: String,
}

/// The format of each log line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogFormat {
    /// One JSON object per line, for Loki.
    Json,
    /// Human-readable lines for local runs.
    Text,
}

/// Token verification (ADR-007).
#[derive(Clone, Debug)]
pub struct AuthConfig {
    /// `JWT_SECRET`: `HS256` secret shared with Auth Service. Required.
    pub jwt_secret: JwtSecret,
}

/// The `HS256` secret. Its `Debug` output never shows the value, so logging the
/// configuration cannot leak it.
#[derive(Clone, PartialEq, Eq)]
pub struct JwtSecret(String);

impl JwtSecret {
    pub fn new(secret: impl Into<String>) -> Self {
        JwtSecret(secret.into())
    }

    /// The secret as the UTF-8 bytes Auth Service signs with.
    pub fn as_bytes(&self) -> &[u8] {
        self.0.as_bytes()
    }
}

impl fmt::Debug for JwtSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("JwtSecret([redacted])")
    }
}

/// Incoming HTTP requests (ADR-008).
#[derive(Clone, Debug)]
pub struct HttpConfig {
    /// `HTTP_REQUEST_TIMEOUT_MS`: total time for one incoming request.
    pub request_timeout: Duration,
    /// `HTTP_RETRY_AFTER_SECONDS`: `Retry-After` on a 503 when no better value is known.
    pub retry_after_seconds: u64,
    /// `PUBLIC_BASE_PATH`: path prefix a gateway serves the service under and
    /// strips before forwarding (e.g. `/aura`). Empty when not set. Only URLs
    /// handed to clients use it; routes stay unprefixed.
    pub public_base_path: String,
}

/// PostgreSQL connections (ADR-008).
#[derive(Clone, Debug)]
pub struct DbConfig {
    /// `DB_POOL_ACQUIRE_TIMEOUT_MS`: wait for a pooled connection.
    pub pool_acquire_timeout: Duration,
    /// `DB_STATEMENT_TIMEOUT_MS`: longest single SQL statement.
    pub statement_timeout: Duration,
}

/// List endpoints (ADR-006).
#[derive(Clone, Copy, Debug)]
pub struct PaginationConfig {
    /// `EVENTS_PAGE_SIZE_DEFAULT`: `per_page` when the request has none.
    pub default_page_size: u64,
    /// `EVENTS_PAGE_SIZE_MAX`: largest `per_page` accepted.
    pub max_page_size: u64,
}

/// Venue Service client (C2, ADR-008).
#[derive(Clone, Debug)]
pub struct VenueConfig {
    /// `VENUE_SERVICE_URL`
    pub base_url: String,
    /// `VENUE_SERVICE_TIMEOUT_MS`: one attempt to Venue Service.
    pub timeout: Duration,
}

/// Retries of outgoing calls (ADR-008).
#[derive(Clone, Debug)]
pub struct RetryConfig {
    /// `RETRY_MAX_ATTEMPTS`: attempts per call, including the first.
    pub max_attempts: u32,
    /// `RETRY_BASE_DELAY_MS`
    pub base_delay: Duration,
    /// `RETRY_MAX_DELAY_MS`
    pub max_delay: Duration,
}

/// Circuit breaker per outgoing dependency (ADR-008).
#[derive(Clone, Debug)]
pub struct BreakerConfig {
    /// `CIRCUIT_BREAKER_FAILURE_THRESHOLD`
    pub failure_threshold: u32,
    /// `CIRCUIT_BREAKER_OPEN_SECONDS`
    pub open_duration: Duration,
}

/// Scheduled publish job (C6, ADR-003).
#[derive(Clone, Debug)]
pub struct PublishJobConfig {
    /// `EVENT_VISIBILITY_LEAD_DAYS`, in days of 24 hours.
    pub visibility_lead_days: u32,
    /// `EVENT_PUBLISH_JOB_INTERVAL_SECONDS`
    pub interval: Duration,
    /// `EVENT_PUBLISH_JOB_BATCH_SIZE`
    pub batch_size: u32,
}

/// Outbox relay (ADR-004, ADR-008, ADR-009).
#[derive(Clone, Debug)]
pub struct OutboxConfig {
    /// `OUTBOX_RELAY_INTERVAL_MS`
    pub relay_interval: Duration,
    /// `OUTBOX_RELAY_BATCH_SIZE`
    pub batch_size: u32,
    /// `OUTBOX_RELAY_MAX_BACKOFF_MS`
    pub max_backoff: Duration,
}

/// Kafka producer (C6, ADR-008).
#[derive(Clone, Debug)]
pub struct KafkaConfig {
    /// `KAFKA_BROKERS`
    pub brokers: String,
    /// `KAFKA_EVENTS_TOPIC`
    pub events_topic: String,
    /// `KAFKA_MESSAGE_TIMEOUT_MS`
    pub message_timeout: Duration,
}

/// `Idempotency-Key` records (ADR-008).
#[derive(Clone, Debug)]
pub struct IdempotencyConfig {
    /// `IDEMPOTENCY_KEY_TTL_HOURS`
    pub key_ttl: Duration,
}

/// Every problem found in the configuration, reported together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError {
    pub problems: Vec<String>,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "invalid configuration:")?;
        for problem in &self.problems {
            writeln!(f, "  - {problem}")?;
        }
        Ok(())
    }
}

impl std::error::Error for ConfigError {}

/// Reads variables through a lookup function and records every problem.
struct Reader<F> {
    lookup: F,
    problems: Vec<String>,
}

impl<F: Fn(&str) -> Option<String>> Reader<F> {
    fn required_string(&mut self, name: &str) -> String {
        match (self.lookup)(name) {
            Some(value) if !value.trim().is_empty() => value,
            _ => {
                self.problems.push(format!("{name} is required"));
                String::new()
            }
        }
    }

    fn string(&mut self, name: &str, default: &str) -> String {
        match (self.lookup)(name) {
            None => default.to_string(),
            Some(value) if value.trim().is_empty() => {
                self.problems.push(format!("{name} must not be empty"));
                default.to_string()
            }
            Some(value) => value,
        }
    }

    /// A positive integer that fits in `u64`.
    fn positive(&mut self, name: &str, default: u64) -> u64 {
        let Some(raw) = (self.lookup)(name) else {
            return default;
        };
        match raw.trim().parse::<u64>() {
            Ok(value) if value > 0 => value,
            _ => {
                self.problems
                    .push(format!("{name} must be a positive integer, got {raw:?}"));
                default
            }
        }
    }

    /// A positive integer that fits in `u32`.
    fn positive_u32(&mut self, name: &str, default: u32) -> u32 {
        let value = self.positive(name, u64::from(default));
        u32::try_from(value).unwrap_or_else(|_| {
            self.problems
                .push(format!("{name} must be at most {}, got {value}", u32::MAX));
            default
        })
    }

    /// An optional absolute URL path with no trailing slash, such as `/aura`.
    /// Empty when not set.
    fn base_path(&mut self, name: &str) -> String {
        let Some(raw) = (self.lookup)(name) else {
            return String::new();
        };
        let path_chars = raw
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_' | '~' | '/'));
        if raw.starts_with('/') && !raw.ends_with('/') && path_chars {
            raw
        } else {
            self.problems.push(format!(
                "{name} must be a path that starts with '/' and does not end with '/', such as /aura, got {raw:?}"
            ));
            String::new()
        }
    }

    /// `json` or `text`, without regard to case.
    fn log_format(&mut self, name: &str) -> LogFormat {
        let Some(raw) = (self.lookup)(name) else {
            return LogFormat::Json;
        };
        match raw.trim().to_ascii_lowercase().as_str() {
            "json" => LogFormat::Json,
            "text" => LogFormat::Text,
            _ => {
                self.problems
                    .push(format!("{name} must be json or text, got {raw:?}"));
                LogFormat::Json
            }
        }
    }

    /// A `tracing` filter directive, checked by building the same filter the
    /// service uses. `RUST_LOG` is never read.
    fn log_level(&mut self, name: &str, default: &str) -> String {
        let level = self.string(name, default);
        match tracing_subscriber::EnvFilter::builder().parse(&level) {
            Ok(_) => level,
            Err(err) => {
                self.problems.push(format!(
                    "{name} must be a filter directive such as info or warn,eventManagement_api=debug, got {level:?}: {err}"
                ));
                default.to_string()
            }
        }
    }

    /// A positive integer that fits in `usize`.
    fn positive_usize(&mut self, name: &str, default: usize) -> usize {
        let value = self.positive(name, default as u64);
        usize::try_from(value).unwrap_or_else(|_| {
            self.problems.push(format!(
                "{name} must be at most {}, got {value}",
                usize::MAX
            ));
            default
        })
    }

    /// An optional `http://` URL with a host, returned without a trailing `/`
    /// so a path can be appended. `None` when not set. `https://` is refused:
    /// the exporter is built without TLS (ADR-012).
    fn http_endpoint(&mut self, name: &str) -> Option<String> {
        let raw = (self.lookup)(name)?;
        let trimmed = raw.trim().trim_end_matches('/');
        let problem = match reqwest::Url::parse(trimmed) {
            Ok(url) if url.scheme() == "https" => Some(
                "must be an http:// URL; https is not supported because the exporter is built without TLS"
                    .to_string(),
            ),
            Ok(url) if url.scheme() != "http" || url.host_str().is_none() => {
                Some("must be an http:// URL with a host, such as http://observability.alloy:4318".to_string())
            }
            Ok(url) if url.query().is_some() || url.fragment().is_some() => Some(
                "must not have a query or a fragment, since /v1/traces and /v1/metrics are appended to it"
                    .to_string(),
            ),
            Ok(_) => None,
            Err(err) => Some(format!(
                "must be an http:// URL with a host, such as http://observability.alloy:4318 ({err})"
            )),
        };
        match problem {
            None => Some(trimmed.to_string()),
            Some(problem) => {
                self.problems.push(format!("{name} {problem}, got {raw:?}"));
                None
            }
        }
    }

    fn millis(&mut self, name: &str, default: u64) -> Duration {
        Duration::from_millis(self.positive(name, default))
    }

    fn seconds(&mut self, name: &str, default: u64) -> Duration {
        Duration::from_secs(self.positive(name, default))
    }

    fn hours(&mut self, name: &str, default: u64) -> Duration {
        let hours = self.positive(name, default);
        Duration::from_secs(hours.saturating_mul(3600))
    }
}

/// Reads only `JWT_SECRET` from the environment (and `.env`), for tools such as
/// `dev_token` that need the secret without the rest of the configuration.
pub fn jwt_secret_from_env() -> Result<JwtSecret, ConfigError> {
    dotenvy::dotenv().ok();
    jwt_secret_from_lookup(|name| env::var(name).ok())
}

/// Reads `JWT_SECRET` from any source of variables. Missing or blank is an error.
pub fn jwt_secret_from_lookup<F>(lookup: F) -> Result<JwtSecret, ConfigError>
where
    F: Fn(&str) -> Option<String>,
{
    let mut r = Reader {
        lookup,
        problems: Vec::new(),
    };
    let secret = r.required_string("JWT_SECRET");
    if r.problems.is_empty() {
        Ok(JwtSecret(secret))
    } else {
        Err(ConfigError {
            problems: r.problems,
        })
    }
}

impl AppConfig {
    /// Loads `.env` if present, reads the process environment and exits the
    /// process with every problem listed when the configuration is invalid.
    pub fn from_env() -> Self {
        dotenvy::dotenv().ok();
        match Self::from_lookup(|name| env::var(name).ok()) {
            Ok(config) => config,
            Err(error) => {
                eprintln!("Event Service refuses to start: {error}");
                std::process::exit(1);
            }
        }
    }

    /// Builds the configuration from any source of variables. Tests pass a map.
    pub fn from_lookup<F>(lookup: F) -> Result<Self, ConfigError>
    where
        F: Fn(&str) -> Option<String>,
    {
        let mut r = Reader {
            lookup,
            problems: Vec::new(),
        };

        let otlp_endpoint = r.http_endpoint("OTEL_EXPORTER_OTLP_ENDPOINT");
        let otlp_service_name = r.string("OTEL_SERVICE_NAME", "event-management");
        let otlp_timeout = r.millis("OTEL_EXPORTER_OTLP_TIMEOUT_MS", 10_000);

        let config = AppConfig {
            database_url: r.required_string("DATABASE_URL"),
            server_addr: r.string("SERVER_ADDR", "0.0.0.0:3000"),
            auth: AuthConfig {
                jwt_secret: JwtSecret(r.required_string("JWT_SECRET")),
            },
            http: HttpConfig {
                request_timeout: r.millis("HTTP_REQUEST_TIMEOUT_MS", 10_000),
                retry_after_seconds: r.positive("HTTP_RETRY_AFTER_SECONDS", 2),
                public_base_path: r.base_path("PUBLIC_BASE_PATH"),
            },
            db: DbConfig {
                pool_acquire_timeout: r.millis("DB_POOL_ACQUIRE_TIMEOUT_MS", 3_000),
                statement_timeout: r.millis("DB_STATEMENT_TIMEOUT_MS", 5_000),
            },
            pagination: PaginationConfig {
                default_page_size: r.positive("EVENTS_PAGE_SIZE_DEFAULT", 10),
                max_page_size: r.positive("EVENTS_PAGE_SIZE_MAX", 100),
            },
            venue: VenueConfig {
                base_url: r.string("VENUE_SERVICE_URL", "http://localhost:3001"),
                timeout: r.millis("VENUE_SERVICE_TIMEOUT_MS", 2_000),
            },
            retry: RetryConfig {
                max_attempts: r.positive_u32("RETRY_MAX_ATTEMPTS", 3),
                base_delay: r.millis("RETRY_BASE_DELAY_MS", 100),
                max_delay: r.millis("RETRY_MAX_DELAY_MS", 2_000),
            },
            breaker: BreakerConfig {
                failure_threshold: r.positive_u32("CIRCUIT_BREAKER_FAILURE_THRESHOLD", 5),
                open_duration: r.seconds("CIRCUIT_BREAKER_OPEN_SECONDS", 30),
            },
            publish_job: PublishJobConfig {
                visibility_lead_days: r.positive_u32("EVENT_VISIBILITY_LEAD_DAYS", 10),
                interval: r.seconds("EVENT_PUBLISH_JOB_INTERVAL_SECONDS", 60),
                batch_size: r.positive_u32("EVENT_PUBLISH_JOB_BATCH_SIZE", 100),
            },
            outbox: OutboxConfig {
                relay_interval: r.millis("OUTBOX_RELAY_INTERVAL_MS", 1_000),
                batch_size: r.positive_u32("OUTBOX_RELAY_BATCH_SIZE", 100),
                max_backoff: r.millis("OUTBOX_RELAY_MAX_BACKOFF_MS", 30_000),
            },
            kafka: KafkaConfig {
                brokers: r.string("KAFKA_BROKERS", "localhost:9092"),
                events_topic: r.string("KAFKA_EVENTS_TOPIC", "events.lifecycle"),
                message_timeout: r.millis("KAFKA_MESSAGE_TIMEOUT_MS", 30_000),
            },
            idempotency: IdempotencyConfig {
                key_ttl: r.hours("IDEMPOTENCY_KEY_TTL_HOURS", 24),
            },
            log: LogConfig {
                format: r.log_format("LOG_FORMAT"),
                level: r.log_level("LOG_LEVEL", "info"),
            },
            trace_export: TraceExportConfig {
                endpoint: otlp_endpoint.clone(),
                service_name: otlp_service_name.clone(),
                timeout: otlp_timeout,
                interval: r.millis("OTEL_TRACES_EXPORT_INTERVAL_MS", 5_000),
                max_queue_size: r.positive_usize("OTEL_TRACES_EXPORT_MAX_QUEUE_SIZE", 2_048),
                batch_size: r.positive_usize("OTEL_TRACES_EXPORT_BATCH_SIZE", 512),
            },
            metrics_export: MetricsExportConfig {
                endpoint: otlp_endpoint,
                service_name: otlp_service_name,
                timeout: otlp_timeout,
                interval: r.millis("OTEL_METRICS_EXPORT_INTERVAL_MS", 60_000),
            },
        };

        let pagination = config.pagination;
        if pagination.default_page_size > pagination.max_page_size {
            r.problems.push(format!(
                "EVENTS_PAGE_SIZE_DEFAULT ({}) must not be greater than EVENTS_PAGE_SIZE_MAX ({})",
                pagination.default_page_size, pagination.max_page_size
            ));
        }

        let export = &config.trace_export;
        if export.batch_size > export.max_queue_size {
            r.problems.push(format!(
                "OTEL_TRACES_EXPORT_BATCH_SIZE ({}) must not be greater than OTEL_TRACES_EXPORT_MAX_QUEUE_SIZE ({})",
                export.batch_size, export.max_queue_size
            ));
        }

        if r.problems.is_empty() {
            Ok(config)
        } else {
            Err(ConfigError {
                problems: r.problems,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    const SECRET: &str = "config-test-secret";

    /// Loads `vars` on top of a valid `JWT_SECRET`, which most tests don't care about.
    fn load(vars: &[(&str, &str)]) -> Result<AppConfig, ConfigError> {
        let mut map: HashMap<String, String> =
            HashMap::from([("JWT_SECRET".to_string(), SECRET.to_string())]);
        map.extend(vars.iter().map(|(k, v)| (k.to_string(), v.to_string())));
        AppConfig::from_lookup(|name| map.get(name).cloned())
    }

    /// Loads exactly `vars`, with no `JWT_SECRET` unless given.
    fn load_exact(vars: &[(&str, &str)]) -> Result<AppConfig, ConfigError> {
        let map: HashMap<String, String> = vars
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        AppConfig::from_lookup(|name| map.get(name).cloned())
    }

    #[test]
    fn jwt_secret_is_read() {
        let config = load(&[DB]).unwrap();
        assert_eq!(config.auth.jwt_secret.as_bytes(), SECRET.as_bytes());
    }

    #[test]
    fn missing_jwt_secret_is_named() {
        let problems = load_exact(&[DB]).unwrap_err().problems;
        assert_eq!(problems, vec!["JWT_SECRET is required".to_string()]);
    }

    #[test]
    fn blank_jwt_secret_is_named() {
        let problems = load_exact(&[DB, ("JWT_SECRET", "   ")])
            .unwrap_err()
            .problems;
        assert_eq!(problems, vec!["JWT_SECRET is required".to_string()]);
    }

    #[test]
    fn missing_jwt_secret_and_database_url_are_both_named() {
        let problems = load_exact(&[]).unwrap_err().problems;
        assert!(
            problems.iter().any(|p| p.contains("DATABASE_URL")),
            "{problems:?}"
        );
        assert!(
            problems.iter().any(|p| p.contains("JWT_SECRET")),
            "{problems:?}"
        );
    }

    #[test]
    fn debug_output_hides_jwt_secret() {
        let config = load(&[DB]).unwrap();
        let debug = format!("{config:?}");
        assert!(!debug.contains(SECRET), "{debug}");
        assert!(debug.contains("JwtSecret([redacted])"), "{debug}");
    }

    #[test]
    fn jwt_secret_alone_is_read_from_a_lookup() {
        let secret =
            jwt_secret_from_lookup(|name| (name == "JWT_SECRET").then(|| SECRET.to_string()))
                .unwrap();
        assert_eq!(secret.as_bytes(), SECRET.as_bytes());
    }

    #[test]
    fn jwt_secret_alone_missing_is_named() {
        let problems = jwt_secret_from_lookup(|_| None).unwrap_err().problems;
        assert_eq!(problems, vec!["JWT_SECRET is required".to_string()]);
    }

    const DB: (&str, &str) = ("DATABASE_URL", "postgres://u:p@localhost/db");

    fn problems(vars: &[(&str, &str)]) -> Vec<String> {
        load(vars)
            .expect_err("configuration should be invalid")
            .problems
    }

    #[test]
    fn unset_variables_use_documented_defaults() {
        let config = load(&[DB]).unwrap();

        assert_eq!(config.http.request_timeout, Duration::from_millis(10_000));
        assert_eq!(config.http.retry_after_seconds, 2);
        assert_eq!(config.db.pool_acquire_timeout, Duration::from_millis(3_000));
        assert_eq!(config.db.statement_timeout, Duration::from_millis(5_000));
        assert_eq!(config.pagination.default_page_size, 10);
        assert_eq!(config.pagination.max_page_size, 100);
        assert_eq!(config.venue.timeout, Duration::from_millis(2_000));
        assert_eq!(config.venue.base_url, "http://localhost:3001");
        assert_eq!(config.retry.max_attempts, 3);
        assert_eq!(config.retry.base_delay, Duration::from_millis(100));
        assert_eq!(config.retry.max_delay, Duration::from_millis(2_000));
        assert_eq!(config.breaker.failure_threshold, 5);
        assert_eq!(config.breaker.open_duration, Duration::from_secs(30));
        assert_eq!(config.publish_job.visibility_lead_days, 10);
        assert_eq!(config.publish_job.interval, Duration::from_secs(60));
        assert_eq!(config.publish_job.batch_size, 100);
        assert_eq!(config.outbox.relay_interval, Duration::from_millis(1_000));
        assert_eq!(config.outbox.batch_size, 100);
        assert_eq!(config.outbox.max_backoff, Duration::from_millis(30_000));
        assert_eq!(config.kafka.brokers, "localhost:9092");
        assert_eq!(config.kafka.events_topic, "events.lifecycle");
        assert_eq!(config.kafka.message_timeout, Duration::from_millis(30_000));
        assert_eq!(config.idempotency.key_ttl, Duration::from_secs(24 * 3600));
        assert_eq!(config.server_addr, "0.0.0.0:3000");
        assert_eq!(config.http.public_base_path, "");
        assert_eq!(config.log.format, LogFormat::Json);
        assert_eq!(config.log.level, "info");
        assert_eq!(config.trace_export.endpoint, None);
        assert_eq!(config.trace_export.service_name, "event-management");
        assert_eq!(config.trace_export.timeout, Duration::from_millis(10_000));
        assert_eq!(config.trace_export.interval, Duration::from_millis(5_000));
        assert_eq!(config.trace_export.max_queue_size, 2_048);
        assert_eq!(config.trace_export.batch_size, 512);
        assert_eq!(config.metrics_export.endpoint, None);
        assert_eq!(config.metrics_export.service_name, "event-management");
        assert_eq!(config.metrics_export.timeout, Duration::from_millis(10_000));
        assert_eq!(
            config.metrics_export.interval,
            Duration::from_millis(60_000)
        );
    }

    // --- Span export (observability-traces) ------------------------------------

    #[test]
    fn export_variables_are_read() {
        let config = load(&[
            DB,
            (
                "OTEL_EXPORTER_OTLP_ENDPOINT",
                "http://observability.alloy:4318",
            ),
            ("OTEL_SERVICE_NAME", "events-staging"),
            ("OTEL_EXPORTER_OTLP_TIMEOUT_MS", "500"),
            ("OTEL_TRACES_EXPORT_INTERVAL_MS", "100"),
            ("OTEL_TRACES_EXPORT_MAX_QUEUE_SIZE", "10"),
            ("OTEL_TRACES_EXPORT_BATCH_SIZE", "10"),
        ])
        .unwrap();
        let export = config.trace_export;
        assert_eq!(
            export.endpoint.as_deref(),
            Some("http://observability.alloy:4318")
        );
        assert_eq!(export.service_name, "events-staging");
        assert_eq!(export.timeout, Duration::from_millis(500));
        assert_eq!(export.interval, Duration::from_millis(100));
        assert_eq!(export.max_queue_size, 10);
        assert_eq!(export.batch_size, 10);
    }

    #[test]
    fn endpoint_with_a_path_loses_its_trailing_slash() {
        for (raw, read) in [
            ("http://collector:4318/", "http://collector:4318"),
            ("http://collector:4318/otlp/", "http://collector:4318/otlp"),
            ("http://127.0.0.1:4318", "http://127.0.0.1:4318"),
        ] {
            let config = load(&[DB, ("OTEL_EXPORTER_OTLP_ENDPOINT", raw)]).unwrap();
            assert_eq!(config.trace_export.endpoint.as_deref(), Some(read), "{raw}");
        }
    }

    #[test]
    fn endpoint_that_is_not_an_http_url_is_named() {
        for raw in [
            "observability.alloy:4318",
            "https://collector:4318",
            "grpc://collector:4317",
            "http://",
            "http://collector:4318?x=1",
            "",
        ] {
            let problems = problems(&[DB, ("OTEL_EXPORTER_OTLP_ENDPOINT", raw)]);
            assert_eq!(problems.len(), 1, "{raw:?}: {problems:?}");
            assert!(
                problems[0].contains("OTEL_EXPORTER_OTLP_ENDPOINT"),
                "{problems:?}"
            );
        }
    }

    #[test]
    fn https_endpoint_says_tls_is_not_supported() {
        let problems = problems(&[
            DB,
            ("OTEL_EXPORTER_OTLP_ENDPOINT", "https://collector:4318"),
        ]);
        assert!(problems[0].contains("TLS"), "{problems:?}");
    }

    #[test]
    fn zero_export_interval_is_named() {
        let problems = problems(&[DB, ("OTEL_TRACES_EXPORT_INTERVAL_MS", "0")]);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(
            problems[0].contains("OTEL_TRACES_EXPORT_INTERVAL_MS"),
            "{problems:?}"
        );
    }

    #[test]
    fn invalid_export_sizes_and_timeout_are_named() {
        let problems = problems(&[
            DB,
            ("OTEL_EXPORTER_OTLP_TIMEOUT_MS", "10s"),
            ("OTEL_TRACES_EXPORT_MAX_QUEUE_SIZE", "0"),
            ("OTEL_TRACES_EXPORT_BATCH_SIZE", "-1"),
        ]);
        assert_eq!(problems.len(), 3, "{problems:?}");
        for name in [
            "OTEL_EXPORTER_OTLP_TIMEOUT_MS",
            "OTEL_TRACES_EXPORT_MAX_QUEUE_SIZE",
            "OTEL_TRACES_EXPORT_BATCH_SIZE",
        ] {
            assert!(
                problems.iter().any(|p| p.contains(name)),
                "{name}: {problems:?}"
            );
        }
    }

    #[test]
    fn export_batch_larger_than_the_queue_is_named() {
        let problems = problems(&[
            DB,
            ("OTEL_TRACES_EXPORT_BATCH_SIZE", "1000"),
            ("OTEL_TRACES_EXPORT_MAX_QUEUE_SIZE", "100"),
        ]);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("OTEL_TRACES_EXPORT_BATCH_SIZE"));
        assert!(problems[0].contains("OTEL_TRACES_EXPORT_MAX_QUEUE_SIZE"));
    }

    #[test]
    fn empty_service_name_is_named() {
        let problems = problems(&[DB, ("OTEL_SERVICE_NAME", "")]);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("OTEL_SERVICE_NAME"), "{problems:?}");
    }

    #[test]
    fn sdk_endpoint_variable_is_not_read() {
        let config = load(&[
            DB,
            (
                "OTEL_EXPORTER_OTLP_TRACES_ENDPOINT",
                "http://collector:4318/v1/traces",
            ),
            (
                "OTEL_EXPORTER_OTLP_METRICS_ENDPOINT",
                "http://collector:4318/v1/metrics",
            ),
            ("OTEL_METRIC_EXPORT_INTERVAL", "500"),
        ])
        .unwrap();
        assert_eq!(config.trace_export.endpoint, None);
        assert_eq!(config.metrics_export.endpoint, None);
        assert_eq!(
            config.metrics_export.interval,
            Duration::from_millis(60_000)
        );
    }

    // --- Metrics export (observability-metrics) ---------------------------------

    #[test]
    fn metrics_export_variables_are_read() {
        let config = load(&[
            DB,
            (
                "OTEL_EXPORTER_OTLP_ENDPOINT",
                "http://observability.alloy:4318/",
            ),
            ("OTEL_SERVICE_NAME", "events-staging"),
            ("OTEL_EXPORTER_OTLP_TIMEOUT_MS", "750"),
            ("OTEL_METRICS_EXPORT_INTERVAL_MS", "2500"),
        ])
        .unwrap();
        let metrics = config.metrics_export;
        assert_eq!(
            metrics.endpoint.as_deref(),
            Some("http://observability.alloy:4318")
        );
        assert_eq!(metrics.service_name, "events-staging");
        assert_eq!(metrics.timeout, Duration::from_millis(750));
        assert_eq!(metrics.interval, Duration::from_millis(2_500));
    }

    #[test]
    fn zero_metrics_export_interval_is_named() {
        let problems = problems(&[DB, ("OTEL_METRICS_EXPORT_INTERVAL_MS", "0")]);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(
            problems[0].contains("OTEL_METRICS_EXPORT_INTERVAL_MS"),
            "{problems:?}"
        );
    }

    #[test]
    fn invalid_metrics_export_interval_is_named() {
        for raw in ["-10", "60s", ""] {
            let problems = problems(&[DB, ("OTEL_METRICS_EXPORT_INTERVAL_MS", raw)]);
            assert_eq!(problems.len(), 1, "{raw:?}: {problems:?}");
            assert!(
                problems[0].contains("OTEL_METRICS_EXPORT_INTERVAL_MS"),
                "{raw:?}: {problems:?}"
            );
        }
    }

    // --- LOG_FORMAT and LOG_LEVEL (observability-logs) ---------------------------

    #[test]
    fn log_format_and_level_are_read() {
        let config = load(&[
            DB,
            ("LOG_FORMAT", "TEXT"),
            ("LOG_LEVEL", "warn,eventManagement_api=debug"),
        ])
        .unwrap();
        assert_eq!(config.log.format, LogFormat::Text);
        assert_eq!(config.log.level, "warn,eventManagement_api=debug");
        assert_eq!(
            load(&[DB, ("LOG_FORMAT", "json")]).unwrap().log.format,
            LogFormat::Json
        );
    }

    #[test]
    fn unknown_log_format_is_named() {
        let problems = problems(&[DB, ("LOG_FORMAT", "xml")]);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("LOG_FORMAT"), "{problems:?}");
    }

    #[test]
    fn unknown_level_for_a_target_is_named() {
        let problems = problems(&[DB, ("LOG_LEVEL", "info,sqlx=loud")]);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("LOG_LEVEL"), "{problems:?}");
    }

    #[test]
    fn malformed_log_level_is_named() {
        let problems = problems(&[DB, ("LOG_LEVEL", "[")]);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("LOG_LEVEL"), "{problems:?}");
    }

    #[test]
    fn empty_log_level_is_named() {
        let problems = problems(&[DB, ("LOG_LEVEL", "")]);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("LOG_LEVEL"), "{problems:?}");
    }

    #[test]
    fn invalid_log_format_and_level_are_both_named() {
        let problems = problems(&[DB, ("LOG_FORMAT", "xml"), ("LOG_LEVEL", "info,sqlx=loud")]);
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert!(problems.iter().any(|p| p.contains("LOG_FORMAT")));
        assert!(problems.iter().any(|p| p.contains("LOG_LEVEL")));
    }

    #[test]
    fn rust_log_does_not_set_the_level() {
        let config = load(&[DB, ("RUST_LOG", "trace")]).unwrap();
        assert_eq!(config.log.level, "info");
    }

    #[test]
    fn public_base_path_is_read() {
        for path in ["/aura", "/teams/aura"] {
            let config = load(&[DB, ("PUBLIC_BASE_PATH", path)]).unwrap();
            assert_eq!(config.http.public_base_path, path);
        }
    }

    #[test]
    fn invalid_public_base_path_is_rejected() {
        for path in ["aura", "/aura/", "", "/aura?x=1"] {
            let problems = problems(&[DB, ("PUBLIC_BASE_PATH", path)]);
            assert_eq!(problems.len(), 1, "{path:?}: {problems:?}");
            assert!(problems[0].contains("PUBLIC_BASE_PATH"), "{problems:?}");
        }
    }

    #[test]
    fn invalid_public_base_path_is_named_with_other_problems() {
        let problems = problems(&[
            DB,
            ("PUBLIC_BASE_PATH", "aura"),
            ("RETRY_MAX_ATTEMPTS", "0"),
        ]);
        assert_eq!(problems.len(), 2, "{problems:?}");
    }

    #[test]
    fn set_variable_overrides_default() {
        let config = load(&[DB, ("EVENTS_PAGE_SIZE_MAX", "50")]).unwrap();
        assert_eq!(config.pagination.max_page_size, 50);
    }

    #[test]
    fn missing_database_url_is_named() {
        let problems = problems(&[]);
        assert_eq!(problems, vec!["DATABASE_URL is required".to_string()]);
    }

    #[test]
    fn zero_value_is_rejected() {
        let problems = problems(&[DB, ("RETRY_MAX_ATTEMPTS", "0")]);
        assert_eq!(problems.len(), 1);
        assert!(problems[0].contains("RETRY_MAX_ATTEMPTS"), "{problems:?}");
    }

    #[test]
    fn non_numeric_value_is_rejected() {
        let problems = problems(&[DB, ("DB_STATEMENT_TIMEOUT_MS", "5s")]);
        assert_eq!(problems.len(), 1);
        assert!(
            problems[0].contains("DB_STATEMENT_TIMEOUT_MS"),
            "{problems:?}"
        );
    }

    #[test]
    fn every_invalid_value_is_named() {
        let problems = problems(&[
            DB,
            ("OUTBOX_RELAY_BATCH_SIZE", "-1"),
            ("HTTP_RETRY_AFTER_SECONDS", "abc"),
        ]);
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert!(
            problems
                .iter()
                .any(|p| p.contains("OUTBOX_RELAY_BATCH_SIZE"))
        );
        assert!(
            problems
                .iter()
                .any(|p| p.contains("HTTP_RETRY_AFTER_SECONDS"))
        );
    }

    #[test]
    fn value_too_large_for_its_type_is_rejected() {
        let problems = problems(&[DB, ("RETRY_MAX_ATTEMPTS", "4294967296")]);
        assert!(problems[0].contains("RETRY_MAX_ATTEMPTS"), "{problems:?}");
    }

    #[test]
    fn empty_string_variable_is_rejected() {
        let problems = problems(&[DB, ("KAFKA_BROKERS", "")]);
        assert!(problems[0].contains("KAFKA_BROKERS"), "{problems:?}");
    }

    #[test]
    fn default_page_size_above_maximum_is_rejected() {
        let problems = problems(&[
            DB,
            ("EVENTS_PAGE_SIZE_DEFAULT", "200"),
            ("EVENTS_PAGE_SIZE_MAX", "100"),
        ]);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("EVENTS_PAGE_SIZE_DEFAULT"));
        assert!(problems[0].contains("EVENTS_PAGE_SIZE_MAX"));
    }

    #[test]
    fn error_message_lists_every_problem() {
        let error = load(&[("RETRY_MAX_ATTEMPTS", "0")]).unwrap_err();
        let message = error.to_string();
        assert!(message.contains("DATABASE_URL"));
        assert!(message.contains("RETRY_MAX_ATTEMPTS"));
    }
}
