//! Service-level tests that need no HTTP: request time parsing (ADR-010).

use eventManagement_api::{
    core::error::AppError, model::dtos::RequestTime, service::request_time::parse_request_time,
};

// ==================== Request times (ADR-010) ====================

#[test]
fn test_request_time_with_offset_is_converted_to_utc() {
    let parsed =
        parse_request_time(&RequestTime("2099-12-01T10:00:00-06:00".into()), "date").unwrap();
    assert_eq!(parsed.to_rfc3339(), "2099-12-01T16:00:00+00:00");

    let zulu = parse_request_time(&RequestTime("2099-12-01T16:00:00Z".into()), "date").unwrap();
    assert_eq!(parsed, zulu);
}

#[test]
fn test_request_time_without_offset_is_422() {
    let err = parse_request_time(&RequestTime("2099-12-01T10:00:00".into()), "date").unwrap_err();
    match err {
        AppError::UnprocessableEntity(msg) => {
            assert!(msg.contains("date"), "{msg}");
            assert!(msg.contains("timezone offset"), "{msg}");
        }
        other => panic!("expected 422, got {other:?}"),
    }
}

#[test]
fn test_request_time_that_is_not_a_time_is_400() {
    let err = parse_request_time(&RequestTime("tomorrow".into()), "date").unwrap_err();
    assert!(matches!(err, AppError::BadRequest(_)), "{err:?}");
}

#[test]
fn test_request_time_that_is_not_a_string_is_rejected_by_parsing() {
    // A JSON number never becomes a RequestTime; the body extractor turns this into a 400.
    let parsed: Result<RequestTime, _> = serde_json::from_str("1700000000");
    assert!(parsed.is_err());
}
