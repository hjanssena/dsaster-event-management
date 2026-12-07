//! Bearer token extractors (ADR-007).
//!
//! The caller's identity comes only from a token verified by `AppState::token_verifier`.
//! These extractors answer "who is calling"; role and ownership are checked in the
//! service layer.

use std::convert::Infallible;

use axum::{
    async_trait,
    extract::FromRequestParts,
    http::{header::AUTHORIZATION, request::Parts},
};

use crate::AppState;
use crate::core::error::AppError;
use crate::metrics::AuthRejectionReason;
use crate::service::Identity;

/// Message of the `401` when no bearer token is sent.
pub const MISSING_TOKEN_MESSAGE: &str = "Missing bearer token";

/// A verified caller, for organizer endpoints. A missing, malformed or rejected
/// token gets `401`.
pub struct Authenticated(pub Identity);

#[async_trait]
impl FromRequestParts<AppState> for Authenticated {
    type Rejection = AppError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let Some(token) = bearer_token(parts) else {
            state
                .auth_metrics
                .record_rejected(AuthRejectionReason::Missing);
            return Err(AppError::Unauthorized(MISSING_TOKEN_MESSAGE.to_string()));
        };
        state.token_verifier.verify(token).map(Authenticated)
    }
}

/// The caller if a valid token was sent, for public endpoints. A missing, malformed
/// or rejected token is an anonymous caller (`None`): this extractor never fails, so
/// a public endpoint never answers `401` or `403`.
pub struct MaybeAuthenticated(pub Option<Identity>);

#[async_trait]
impl FromRequestParts<AppState> for MaybeAuthenticated {
    type Rejection = Infallible;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let identity =
            bearer_token(parts).and_then(|token| state.token_verifier.verify(token).ok());
        Ok(MaybeAuthenticated(identity))
    }
}

/// The token of an `Authorization: Bearer <token>` header (the scheme is matched
/// without case), or `None` when there is no such header or the token is empty.
fn bearer_token(parts: &Parts) -> Option<&str> {
    let value = parts.headers.get(AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    let token = token.trim();

    (scheme.eq_ignore_ascii_case("bearer") && !token.is_empty()).then_some(token)
}
