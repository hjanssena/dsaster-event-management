//! Real `HS256` tokens for tests (ADR-007, ADR-011).
//!
//! Tokens are signed with `TEST_JWT_SECRET` the way Auth Service signs them, and
//! the router under test verifies them with the real verifier. The bad tokens
//! here cover every `401` case.

use std::sync::Arc;

use chrono::{Duration, Utc};
use jsonwebtoken::{Algorithm, EncodingKey, Header};
use serde_json::{Value, json};
use uuid::Uuid;

use eventManagement_api::config::JwtSecret;
use eventManagement_api::service::{Hs256TokenVerifier, TokenVerifier, token_verifier::sign_token};

/// Secret the test router verifies with. Never used outside tests.
pub const TEST_JWT_SECRET: &str = "event-service-test-secret";

/// A fixed organizer for tests that need a known owner.
pub const ORGANIZER_ID: Uuid = Uuid::from_u128(0x11111111_1111_1111_1111_111111111111);

/// A fixed venue owner, for `403` tests.
pub const VENUE_OWNER_ID: Uuid = Uuid::from_u128(0x22222222_2222_2222_2222_222222222222);

/// `{"alg":"none","typ":"JWT"}` in base64url, for an unsigned token.
const ALG_NONE_HEADER: &str = "eyJhbGciOiJub25lIiwidHlwIjoiSldUIn0";

pub fn secret() -> JwtSecret {
    JwtSecret::new(TEST_JWT_SECRET)
}

/// The verifier the test router uses.
pub fn verifier() -> Arc<dyn TokenVerifier> {
    Arc::new(Hs256TokenVerifier::new(&secret()))
}

/// A valid token for `sub` with `role`, expiring in one hour.
pub fn token_with_role(sub: Uuid, role: &str) -> String {
    sign_token(&secret(), sub, role, Utc::now() + Duration::hours(1))
}

/// A valid `ORGANIZER` token for `sub`.
pub fn organizer_token(sub: Uuid) -> String {
    token_with_role(sub, "ORGANIZER")
}

/// A token that expired an hour ago.
pub fn expired_token(sub: Uuid) -> String {
    sign_token(&secret(), sub, "ORGANIZER", Utc::now() - Duration::hours(1))
}

/// A valid-looking organizer token signed with another secret.
pub fn wrong_secret_token(sub: Uuid) -> String {
    sign_token(
        &JwtSecret::new("not-the-test-secret"),
        sub,
        "ORGANIZER",
        Utc::now() + Duration::hours(1),
    )
}

/// An organizer token signed with the test secret but `HS512`.
pub fn hs512_token(sub: Uuid) -> String {
    encode(
        Algorithm::HS512,
        json!({"sub": sub, "role": "ORGANIZER", "exp": in_one_hour()}),
    )
}

/// An organizer token with `alg: none` and no signature.
pub fn unsigned_token(sub: Uuid) -> String {
    let payload = organizer_token(sub)
        .split('.')
        .nth(1)
        .expect("a JWT has a payload")
        .to_string();
    format!("{ALG_NONE_HEADER}.{payload}.")
}

/// An `HS256` token signed with the test secret, with exactly these claims.
pub fn token_from_claims(claims: Value) -> String {
    encode(Algorithm::HS256, claims)
}

/// Every token an organizer endpoint must answer with `401`, with its name.
pub fn rejected_tokens() -> Vec<(&'static str, String)> {
    let sub = Uuid::new_v4();
    vec![
        ("expired", expired_token(sub)),
        ("wrong secret", wrong_secret_token(sub)),
        ("HS512", hs512_token(sub)),
        ("alg none", unsigned_token(sub)),
        (
            "no exp",
            token_from_claims(json!({"sub": sub, "role": "ORGANIZER"})),
        ),
        (
            "no role",
            token_from_claims(json!({"sub": sub, "exp": in_one_hour()})),
        ),
        (
            "non-UUID sub",
            token_from_claims(json!({"sub": "abc", "role": "ORGANIZER", "exp": in_one_hour()})),
        ),
        ("not a JWT", "not-a-jwt".to_string()),
        ("mock token", format!("mock:{ORGANIZER_ID}")),
    ]
}

/// The `Authorization` header value for a token.
pub fn bearer(token: &str) -> String {
    format!("Bearer {token}")
}

/// The `Authorization` header value of a valid organizer token for `sub`.
pub fn organizer_bearer(sub: Uuid) -> String {
    bearer(&organizer_token(sub))
}

/// The `Authorization` header value of a valid `VENUE_OWNER` token.
pub fn venue_owner_bearer() -> String {
    bearer(&token_with_role(VENUE_OWNER_ID, "VENUE_OWNER"))
}

fn in_one_hour() -> i64 {
    (Utc::now() + Duration::hours(1)).timestamp()
}

fn encode(alg: Algorithm, claims: Value) -> String {
    jsonwebtoken::encode(
        &Header::new(alg),
        &claims,
        &EncodingKey::from_secret(TEST_JWT_SECRET.as_bytes()),
    )
    .expect("signing a test token")
}
