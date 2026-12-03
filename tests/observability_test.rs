//! What Event Service logs and the trace context of its work
//! (`observability-logs` and `observability-traces` specs, ADR-012).
//! Each test captures the lines of the production subscriber.

mod common;

use std::collections::HashMap;

use eventManagement_api::config::AppConfig;

use common::logs::{capture, capture_json};

/// The log configuration Event Service reads from these variables.
fn log_config(vars: &[(&str, &str)]) -> eventManagement_api::config::LogConfig {
    let mut map: HashMap<&str, &str> = HashMap::from([
        ("DATABASE_URL", "postgres://u:p@localhost/db"),
        ("JWT_SECRET", "observability-test-secret"),
    ]);
    map.extend(vars.iter().copied());
    AppConfig::from_lookup(|name| map.get(name).map(|v| v.to_string()))
        .unwrap()
        .log
}

// --- Log level filter ------------------------------------------------------------

#[test]
fn default_level_writes_info_and_not_debug() {
    let capture = capture(&log_config(&[]));
    tracing::debug!("hidden debug record");
    tracing::info!("visible info record");

    let messages: Vec<_> = capture
        .logs
        .lines()
        .into_iter()
        .map(|line| line["message"].clone())
        .collect();
    assert_eq!(messages, vec!["visible info record"]);
}

#[test]
fn level_per_target() {
    let capture = capture_json("warn,eventManagement_api=debug");
    tracing::debug!(target: "eventManagement_api::service", "service debug record");
    tracing::info!(target: "another_crate", "other info record");

    let logs = &capture.logs;
    assert_eq!(logs.one("service debug record")["level"], "DEBUG");
    assert!(logs.with_message("other info record").is_empty());
}

#[test]
fn rust_log_does_not_change_what_is_written() {
    let capture = capture(&log_config(&[("RUST_LOG", "trace")]));
    tracing::debug!("debug record under RUST_LOG=trace");
    assert!(capture.logs.lines().is_empty(), "{}", capture.logs.text());
}

// --- Trace ids only inside spans -----------------------------------------------------

#[test]
fn line_outside_a_span_has_no_trace_ids() {
    let capture = capture_json("info");
    tracing::info!("startup record");

    let line = capture.logs.one("startup record");
    assert!(line.get("trace_id").is_none(), "{line}");
    assert!(line.get("span_id").is_none(), "{line}");
}
