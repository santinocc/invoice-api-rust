//! The check on every protected route: an extractor that reads the bearer token.

use std::marker::PhantomData;

use axum::extract::FromRequestParts;
use axum::http::header::AUTHORIZATION;
use axum::http::request::Parts;

use crate::auth::{Claims, Role, TokenError};
use crate::error::ApiError;
use crate::http::AppState;

/// The lowest role a route accepts. One marker type per role, so a handler
/// can say `Auth<Writer>` in its signature.
pub trait Level {
    const ROLE: Role;
}

pub struct Reader;
pub struct Writer;
pub struct Admin;

impl Level for Reader {
    const ROLE: Role = Role::Reader;
}
impl Level for Writer {
    const ROLE: Role = Role::Writer;
}
impl Level for Admin {
    const ROLE: Role = Role::Admin;
}

/// Proof that the caller may use this route. `claims` is empty when auth is switched off.
pub struct Auth<L> {
    pub claims: Option<Claims>,
    level: PhantomData<L>,
}

impl<L: Level> FromRequestParts<AppState> for Auth<L> {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        let Some(tokens) = &state.tokens else {
            return Ok(Auth {
                claims: None,
                level: PhantomData,
            });
        };
        let token = parts
            .headers
            .get(AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("Bearer "))
            .ok_or(ApiError::Unauthorized("missing bearer token"))?;
        let claims = tokens.verify(token).map_err(|error| match error {
            TokenError::Expired => ApiError::Unauthorized("token expired"),
            TokenError::Invalid => ApiError::Unauthorized("invalid token"),
        })?;
        if !claims.role.allows(L::ROLE) {
            return Err(ApiError::Forbidden);
        }
        Ok(Auth {
            claims: Some(claims),
            level: PhantomData,
        })
    }
}
