use aide::OperationInput;
use axum::extract::FromRequestParts;
use http::{StatusCode, request::Parts};

use super::Principal;
use crate::app::models::Access;
use crate::web::RouterState;
use crate::web::webext::ApiError;

/// Authenticated API key and its resource permissions.
pub(crate) struct ApiKey {
    pub id: String,
    pub access: Access,
}

impl OperationInput for ApiKey {}

impl FromRequestParts<RouterState> for ApiKey {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, app: &RouterState) -> Result<Self, ApiError> {
        match Principal::bearer(app, &parts.headers, "/api/v1").await? {
            Some(Principal::ApiKey { id, access }) => Ok(Self { id, access }),
            _ => Err(ApiError::new(StatusCode::UNAUTHORIZED, "Valid API key required")),
        }
    }
}
