//! Bearer token verification (ADR-007).
//!
//! Auth Service issues `HS256` JWTs signed with the shared `JWT_SECRET`, with the
//! claims `sub` (user UUID), `role`, `iat` and `exp`. Event Service verifies them
//! locally: it never calls Auth Service and looks nobody up.

use chrono::{DateTime, Utc};
use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation, errors::ErrorKind};
use serde::{Deserialize, Serialize};
use tracing::debug;
use uuid::Uuid;

use crate::config::JwtSecret;
use crate::core::error::AppError;
use crate::metrics::{AuthMetrics, AuthRejectionReason};

/// Message of every `401` for a token that was sent but not accepted. It never
/// says which check failed.
pub const INVALID_TOKEN_MESSAGE: &str = "Invalid or expired token";

/// Role of the partners who own events, as Auth Service sends it.
pub const ORGANIZER_ROLE: &str = "ORGANIZER";

/// A verified bearer token, kept to forward to services that check it too (such
/// as Venue Service). Its `Debug` never shows the value.
#[derive(Clone, PartialEq, Eq)]
pub struct BearerToken(String);

impl BearerToken {
    pub fn new(token: impl Into<String>) -> Self {
        BearerToken(token.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for BearerToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("BearerToken([redacted])")
    }
}

/// The caller of a request, taken only from a verified token.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    /// The token's `sub`: the user id in Auth Service.
    pub id: Uuid,
    /// The token's `role`, as sent (Auth Service sends it in uppercase).
    pub role: String,
    /// The token itself, to forward to Venue Service.
    pub token: BearerToken,
}

impl Identity {
    /// Whether the caller is an organizer. The role is compared without case.
    pub fn is_organizer(&self) -> bool {
        self.role.eq_ignore_ascii_case(ORGANIZER_ROLE)
    }
}

/// Turns a bearer token into the caller's identity. An unacceptable token is
/// `AppError::Unauthorized`.
pub trait TokenVerifier: Send + Sync {
    fn verify(&self, token: &str) -> Result<Identity, AppError>;
}

/// Claims Event Service reads. `exp` is checked by the validation, not read here.
#[derive(Debug, Serialize, Deserialize)]
struct Claims {
    sub: String,
    role: String,
}

/// Verifies Auth Service tokens: `HS256` only, signed with `JWT_SECRET`, with an
/// unexpired `exp`, a UUID `sub` and a string `role`.
#[derive(Clone)]
pub struct Hs256TokenVerifier {
    key: DecodingKey,
    validation: Validation,
    metrics: AuthMetrics,
}

fn classify_jwt_error(kind: &ErrorKind) -> AuthRejectionReason {
    match kind {
        ErrorKind::ExpiredSignature => AuthRejectionReason::Expired,
        ErrorKind::InvalidSignature => AuthRejectionReason::BadSignature,
        ErrorKind::InvalidAlgorithm
        | ErrorKind::InvalidAlgorithmName
        | ErrorKind::MissingAlgorithm => AuthRejectionReason::BadAlg,
        _ => AuthRejectionReason::Malformed,
    }
}

impl Hs256TokenVerifier {
    pub fn new(secret: &JwtSecret) -> Self {
        Self::with_metrics(secret, AuthMetrics::noop())
    }

    /// Like [`Hs256TokenVerifier::new`], counting rejected tokens by reason via
    /// `metrics` without changing the generic `401` response body (ADR-007, ADR-012).
    pub fn with_metrics(secret: &JwtSecret, metrics: AuthMetrics) -> Self {
        let mut validation = Validation::new(Algorithm::HS256);
        validation.algorithms = vec![Algorithm::HS256];
        validation.set_required_spec_claims(&["exp"]);
        validation.validate_exp = true;
        // Auth Service verifies with no clock tolerance; a leeway would be a new
        // configured duration (ADR-006).
        validation.leeway = 0;
        // The token has no `aud` or `iss` to check (contract, Auth Service).
        validation.validate_aud = false;

        Self {
            key: DecodingKey::from_secret(secret.as_bytes()),
            validation,
            metrics,
        }
    }

    fn decode(&self, token: &str) -> Result<Identity, (AuthRejectionReason, String)> {
        let data = jsonwebtoken::decode::<Claims>(token, &self.key, &self.validation)
            .map_err(|err| (classify_jwt_error(err.kind()), err.to_string()))?;
        let id = Uuid::parse_str(&data.claims.sub).map_err(|_| {
            (
                AuthRejectionReason::Malformed,
                "the sub claim is not a UUID".to_string(),
            )
        })?;
        Ok(Identity {
            id,
            role: data.claims.role,
            token: BearerToken::new(token),
        })
    }
}

impl TokenVerifier for Hs256TokenVerifier {
    fn verify(&self, token: &str) -> Result<Identity, AppError> {
        self.decode(token).map_err(|(reason, detail)| {
            self.metrics.record_rejected(reason);
            debug!("Rejected bearer token ({}): {detail}", reason.as_str());
            AppError::Unauthorized(INVALID_TOKEN_MESSAGE.to_string())
        })
    }
}

#[derive(Serialize)]
struct SignedClaims<'a> {
    sub: String,
    role: &'a str,
    iat: i64,
    exp: i64,
}

/// Signs a token the way Auth Service does, for the developer token command and
/// the tests. Never used to authenticate a request.
pub fn sign_token(secret: &JwtSecret, sub: Uuid, role: &str, expires_at: DateTime<Utc>) -> String {
    let claims = SignedClaims {
        sub: sub.to_string(),
        role,
        iat: Utc::now().timestamp(),
        exp: expires_at.timestamp(),
    };
    jsonwebtoken::encode(
        &Header::new(Algorithm::HS256),
        &claims,
        &EncodingKey::from_secret(secret.as_bytes()),
    )
    .expect("HS256 signing with a byte secret cannot fail")
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;
    use serde_json::json;

    const SECRET: &str = "token-verifier-test-secret";

    fn secret() -> JwtSecret {
        JwtSecret::new(SECRET)
    }

    fn verifier() -> Hs256TokenVerifier {
        Hs256TokenVerifier::new(&secret())
    }

    fn encode(alg: Algorithm, key: &str, claims: serde_json::Value) -> String {
        jsonwebtoken::encode(
            &Header::new(alg),
            &claims,
            &EncodingKey::from_secret(key.as_bytes()),
        )
        .unwrap()
    }

    fn in_one_hour() -> i64 {
        (Utc::now() + Duration::hours(1)).timestamp()
    }

    fn assert_rejected(token: &str) {
        match verifier().verify(token) {
            Err(AppError::Unauthorized(message)) => assert_eq!(message, INVALID_TOKEN_MESSAGE),
            other => panic!("expected 401 for {token:?}, got {other:?}"),
        }
    }

    #[test]
    fn signed_token_verifies_to_its_claims() {
        let sub = Uuid::new_v4();
        let token = sign_token(&secret(), sub, "ORGANIZER", Utc::now() + Duration::hours(1));
        let identity = verifier().verify(&token).unwrap();
        assert_eq!(
            identity,
            Identity {
                id: sub,
                role: "ORGANIZER".to_string(),
                token: BearerToken::new(token.clone()),
            }
        );
        assert!(identity.is_organizer());
        assert_eq!(identity.token.as_str(), token);
        let debug = format!("{identity:?}");
        assert!(!debug.contains(&token), "{debug}");
        assert!(debug.contains("BearerToken([redacted])"), "{debug}");
    }

    #[test]
    fn expired_token_is_rejected() {
        let token = sign_token(
            &secret(),
            Uuid::new_v4(),
            "ORGANIZER",
            Utc::now() - Duration::seconds(5),
        );
        assert_rejected(&token);
    }

    #[test]
    fn wrong_secret_is_rejected() {
        let token = sign_token(
            &JwtSecret::new("another-secret"),
            Uuid::new_v4(),
            "ORGANIZER",
            Utc::now() + Duration::hours(1),
        );
        assert_rejected(&token);
    }

    #[test]
    fn other_algorithm_is_rejected() {
        let claims = json!({"sub": Uuid::new_v4(), "role": "ORGANIZER", "exp": in_one_hour()});
        assert_rejected(&encode(Algorithm::HS512, SECRET, claims));
    }

    #[test]
    fn unsigned_token_is_rejected() {
        let signed = sign_token(
            &secret(),
            Uuid::new_v4(),
            "ORGANIZER",
            Utc::now() + Duration::hours(1),
        );
        let payload = signed.split('.').nth(1).unwrap();
        // {"alg":"none","typ":"JWT"}, the payload, and an empty signature.
        let unsigned = format!("eyJhbGciOiJub25lIiwidHlwIjoiSldUIn0.{payload}.");
        assert_rejected(&unsigned);
    }

    #[test]
    fn missing_exp_is_rejected() {
        let claims = json!({"sub": Uuid::new_v4(), "role": "ORGANIZER"});
        assert_rejected(&encode(Algorithm::HS256, SECRET, claims));
    }

    #[test]
    fn missing_role_is_rejected() {
        let claims = json!({"sub": Uuid::new_v4(), "exp": in_one_hour()});
        assert_rejected(&encode(Algorithm::HS256, SECRET, claims));
    }

    #[test]
    fn non_uuid_sub_is_rejected() {
        let claims = json!({"sub": "abc", "role": "ORGANIZER", "exp": in_one_hour()});
        assert_rejected(&encode(Algorithm::HS256, SECRET, claims));
    }

    #[test]
    fn non_jwt_values_are_rejected() {
        assert_rejected("not-a-jwt");
        assert_rejected("mock:11111111-1111-1111-1111-111111111111");
        assert_rejected("");
    }

    #[test]
    fn organizer_role_is_compared_without_case() {
        let identity = |role: &str| Identity {
            id: Uuid::nil(),
            role: role.to_string(),
            token: BearerToken::new("t"),
        };
        assert!(identity("ORGANIZER").is_organizer());
        assert!(identity("organizer").is_organizer());
        assert!(!identity("VENUE_OWNER").is_organizer());
        assert!(!identity("FAN").is_organizer());
    }

    #[test]
    fn decode_classifies_rejection_reasons() {
        let v = verifier();
        let expired = sign_token(
            &secret(),
            Uuid::new_v4(),
            "ORGANIZER",
            Utc::now() - Duration::seconds(5),
        );
        assert_eq!(
            v.decode(&expired).unwrap_err().0,
            AuthRejectionReason::Expired
        );

        let wrong_secret = sign_token(
            &JwtSecret::new("wrong-secret"),
            Uuid::new_v4(),
            "ORGANIZER",
            Utc::now() + Duration::hours(1),
        );
        assert_eq!(
            v.decode(&wrong_secret).unwrap_err().0,
            AuthRejectionReason::BadSignature
        );

        let wrong_alg = encode(
            Algorithm::HS512,
            SECRET,
            json!({"sub": Uuid::new_v4(), "role": "ORGANIZER", "exp": in_one_hour()}),
        );
        assert_eq!(
            v.decode(&wrong_alg).unwrap_err().0,
            AuthRejectionReason::BadAlg
        );

        let bad_sub = encode(
            Algorithm::HS256,
            SECRET,
            json!({"sub": "not-a-uuid", "role": "ORGANIZER", "exp": in_one_hour()}),
        );
        assert_eq!(
            v.decode(&bad_sub).unwrap_err().0,
            AuthRejectionReason::Malformed
        );
        assert_eq!(
            v.decode("not-a-jwt").unwrap_err().0,
            AuthRejectionReason::Malformed
        );
    }
}
