//! Signing and checking JWTs (HS256), and the three roles.

use std::time::{SystemTime, UNIX_EPOCH};

use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation, decode, encode};
use serde::{Deserialize, Serialize};

const MIN_SECRET_BYTES: usize = 32;

/// Roles are ordered: a writer can do everything a reader can.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Reader,
    Writer,
    Admin,
}

impl Role {
    pub fn allows(self, needed: Role) -> bool {
        self >= needed
    }

    pub fn parse(text: &str) -> Option<Role> {
        match text {
            "reader" => Some(Role::Reader),
            "writer" => Some(Role::Writer),
            "admin" => Some(Role::Admin),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Claims {
    pub sub: String,
    pub role: Role,
    pub exp: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub enum TokenError {
    Expired,
    Invalid,
}

#[derive(Clone)]
pub struct Tokens {
    encoding: EncodingKey,
    decoding: DecodingKey,
}

impl Tokens {
    pub fn new(secret: &str) -> Result<Tokens, String> {
        if secret.len() < MIN_SECRET_BYTES {
            return Err(format!(
                "JWT_SECRET must be at least {MIN_SECRET_BYTES} bytes long"
            ));
        }
        Ok(Tokens {
            encoding: EncodingKey::from_secret(secret.as_bytes()).map_err(|e| e.to_string())?,
            decoding: DecodingKey::from_secret(secret.as_bytes()).map_err(|e| e.to_string())?,
        })
    }

    /// Unset means auth is off; set means it is on, and the secret must be long enough.
    pub fn from_env(value: Option<&str>) -> Result<Option<Tokens>, String> {
        value.map(Tokens::new).transpose()
    }

    pub fn issue(&self, sub: &str, role: Role, ttl_secs: u64) -> String {
        self.issue_until(sub, role, now_secs() + ttl_secs)
    }

    pub fn issue_until(&self, sub: &str, role: Role, exp: u64) -> String {
        let claims = Claims {
            sub: sub.to_string(),
            role,
            exp,
        };
        encode(&Header::new(Algorithm::HS256), &claims, &self.encoding)
            .expect("HS256 signing with a plain secret cannot fail")
    }

    pub fn verify(&self, token: &str) -> Result<Claims, TokenError> {
        let mut rules = Validation::new(Algorithm::HS256);
        rules.leeway = 0;
        rules.set_required_spec_claims(&["exp", "sub"]);
        decode::<Claims>(token, &self.decoding, &rules)
            .map(|data| data.claims)
            .map_err(|error| match error.kind() {
                jsonwebtoken::errors::ErrorKind::ExpiredSignature => TokenError::Expired,
                _ => TokenError::Invalid,
            })
    }
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("the clock is after 1970")
        .as_secs()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &str = "0123456789abcdef0123456789abcdef";

    fn tokens() -> Tokens {
        Tokens::new(SECRET).unwrap()
    }

    #[test]
    fn a_fresh_token_round_trips() {
        let token = tokens().issue("ana", Role::Writer, 60);
        let claims = tokens().verify(&token).unwrap();
        assert_eq!(claims.sub, "ana");
        assert_eq!(claims.role, Role::Writer);
    }

    #[test]
    fn an_expired_token_is_refused_as_expired() {
        let token = tokens().issue_until("ana", Role::Reader, 1);
        assert_eq!(tokens().verify(&token), Err(TokenError::Expired));
    }

    #[test]
    fn a_token_signed_with_another_secret_is_invalid() {
        let other = Tokens::new("ffffffffffffffffffffffffffffffff").unwrap();
        let token = other.issue("ana", Role::Admin, 60);
        assert_eq!(tokens().verify(&token), Err(TokenError::Invalid));
    }

    #[test]
    fn a_tampered_payload_is_invalid() {
        let token = tokens().issue("ana", Role::Reader, 60);
        let parts: Vec<&str> = token.split('.').collect();
        let forged = r#"{"sub":"ana","role":"admin","exp":99999999999}"#;
        let payload =
            base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, forged);
        let tampered = format!("{}.{}.{}", parts[0], payload, parts[2]);
        assert_eq!(tokens().verify(&tampered), Err(TokenError::Invalid));
    }

    #[test]
    fn garbage_is_invalid() {
        assert_eq!(tokens().verify("not a token"), Err(TokenError::Invalid));
        assert_eq!(tokens().verify(""), Err(TokenError::Invalid));
    }

    #[test]
    fn an_unsigned_token_is_invalid() {
        // header {"alg":"none","typ":"JWT"}, payload with admin, empty signature
        let token = "eyJhbGciOiJub25lIiwidHlwIjoiSldUIn0.eyJzdWIiOiJhbmEiLCJyb2xlIjoiYWRtaW4iLCJleHAiOjk5OTk5OTk5OTk5fQ.";
        assert_eq!(tokens().verify(token), Err(TokenError::Invalid));
    }

    #[test]
    fn roles_are_ordered() {
        assert!(Role::Admin.allows(Role::Writer));
        assert!(Role::Writer.allows(Role::Writer));
        assert!(Role::Writer.allows(Role::Reader));
        assert!(!Role::Reader.allows(Role::Writer));
        assert!(!Role::Writer.allows(Role::Admin));
    }

    #[test]
    fn role_parse_knows_three_names() {
        assert_eq!(Role::parse("reader"), Some(Role::Reader));
        assert_eq!(Role::parse("admin"), Some(Role::Admin));
        assert_eq!(Role::parse("root"), None);
        assert_eq!(Role::parse("Admin"), None);
    }

    #[test]
    fn a_short_secret_is_refused() {
        assert!(Tokens::new("short").is_err());
    }

    #[test]
    fn from_env_is_off_when_unset_and_checks_when_set() {
        assert!(Tokens::from_env(None).unwrap().is_none());
        assert!(Tokens::from_env(Some(SECRET)).unwrap().is_some());
        assert!(Tokens::from_env(Some("short")).is_err());
    }
}
