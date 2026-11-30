//! Prints an `HS256` token signed with the local `JWT_SECRET`, for local development
//! and Swagger UI (ADR-007). Event Service accepts no mock tokens, so this stands in
//! for logging in to Auth Service.
//!
//! ```text
//! cargo run --bin dev_token -- [--sub <uuid>] [--role <role>] [--expires-in-seconds <n>]
//! ```

use std::process::ExitCode;

use chrono::{Duration, Utc};
use uuid::Uuid;

use eventManagement_api::config::{JwtSecret, jwt_secret_from_env};
use eventManagement_api::service::token_verifier::{ORGANIZER_ROLE, sign_token};

/// The development organizer, so local events keep the same owner across tokens.
const DEFAULT_SUB: Uuid = Uuid::from_u128(0x11111111_1111_1111_1111_111111111111);

/// Auth Service's token lifetime: 8 hours.
const DEFAULT_EXPIRES_IN_SECONDS: i64 = 8 * 60 * 60;

const USAGE: &str =
    "usage: dev_token [--sub <uuid>] [--role <role>] [--expires-in-seconds <positive integer>]";

#[derive(Debug, PartialEq, Eq)]
struct Options {
    sub: Uuid,
    role: String,
    expires_in_seconds: i64,
}

fn parse_args<I: IntoIterator<Item = String>>(args: I) -> Result<Options, String> {
    let mut options = Options {
        sub: DEFAULT_SUB,
        role: ORGANIZER_ROLE.to_string(),
        expires_in_seconds: DEFAULT_EXPIRES_IN_SECONDS,
    };
    let mut args = args.into_iter();
    while let Some(flag) = args.next() {
        let mut value = || {
            args.next()
                .ok_or_else(|| format!("{flag} needs a value\n{USAGE}"))
        };
        match flag.as_str() {
            "--sub" => {
                let raw = value()?;
                options.sub = Uuid::parse_str(&raw)
                    .map_err(|_| format!("--sub must be a UUID, got {raw:?}"))?;
            }
            "--role" => {
                let role = value()?;
                if role.trim().is_empty() {
                    return Err("--role must not be empty".to_string());
                }
                options.role = role;
            }
            "--expires-in-seconds" => {
                let raw = value()?;
                options.expires_in_seconds = raw
                    .parse::<i64>()
                    .ok()
                    .filter(|seconds| *seconds > 0)
                    .ok_or_else(|| {
                        format!("--expires-in-seconds must be a positive integer, got {raw:?}")
                    })?;
            }
            "-h" | "--help" => return Err(USAGE.to_string()),
            other => return Err(format!("unknown argument {other:?}\n{USAGE}")),
        }
    }
    Ok(options)
}

fn token(secret: &JwtSecret, options: &Options) -> String {
    let expires_at = Utc::now() + Duration::seconds(options.expires_in_seconds);
    sign_token(secret, options.sub, &options.role, expires_at)
}

fn main() -> ExitCode {
    let options = match parse_args(std::env::args().skip(1)) {
        Ok(options) => options,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::FAILURE;
        }
    };
    let secret = match jwt_secret_from_env() {
        Ok(secret) => secret,
        Err(error) => {
            eprintln!("dev_token cannot sign a token: {error}");
            return ExitCode::FAILURE;
        }
    };
    println!("{}", token(&secret, &options));
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use eventManagement_api::service::{Hs256TokenVerifier, TokenVerifier};

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|arg| arg.to_string()).collect()
    }

    fn secret() -> JwtSecret {
        JwtSecret::new("dev-token-test-secret")
    }

    #[test]
    fn default_token_is_an_accepted_organizer() {
        let options = parse_args(args(&[])).unwrap();
        let identity = Hs256TokenVerifier::new(&secret())
            .verify(&token(&secret(), &options))
            .unwrap();
        assert_eq!(identity.id, DEFAULT_SUB);
        assert!(identity.is_organizer());
    }

    #[test]
    fn role_and_subject_can_be_chosen() {
        let sub = Uuid::new_v4();
        let options =
            parse_args(args(&["--sub", &sub.to_string(), "--role", "VENUE_OWNER"])).unwrap();
        let identity = Hs256TokenVerifier::new(&secret())
            .verify(&token(&secret(), &options))
            .unwrap();
        assert_eq!(identity.id, sub);
        assert!(!identity.is_organizer());
    }

    #[test]
    fn token_from_another_secret_is_rejected() {
        let options = parse_args(args(&[])).unwrap();
        let other = JwtSecret::new("another-secret");
        assert!(
            Hs256TokenVerifier::new(&secret())
                .verify(&token(&other, &options))
                .is_err()
        );
    }

    #[test]
    fn bad_arguments_are_errors() {
        assert!(parse_args(args(&["--sub", "abc"])).is_err());
        assert!(parse_args(args(&["--sub"])).is_err());
        assert!(parse_args(args(&["--role", " "])).is_err());
        assert!(parse_args(args(&["--expires-in-seconds", "0"])).is_err());
        assert!(parse_args(args(&["--unknown"])).is_err());
    }
}
