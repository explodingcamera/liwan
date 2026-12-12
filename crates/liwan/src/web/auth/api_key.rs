use aide::OperationInput;
use axum::extract::FromRequestParts;
use http::{StatusCode, header, request::Parts};

use crate::{
    app::models::Access,
    web::{
        RouterState,
        webext::{ApiError, AxumErrExt},
    },
};

/// Authenticated API key and its resource permissions.
pub(in crate::web) struct ApiKey {
    pub id: String,
    pub access: Access,
}

impl OperationInput for ApiKey {}

impl FromRequestParts<RouterState> for ApiKey {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, app: &RouterState) -> Result<Self, ApiError> {
        let invalid_key = || ApiError::new(StatusCode::UNAUTHORIZED, "Valid API key required");
        let token = parts
            .headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split_once(' '))
            .filter(|(scheme, token)| scheme.eq_ignore_ascii_case("Bearer") && !token.is_empty())
            .map(|(_, token)| token.to_owned())
            .ok_or_else(invalid_key)?;
        let app = app.app.clone();
        let key = tokio::task::spawn_blocking(move || app.api_keys.authenticate(&token))
            .await
            .http_status(StatusCode::INTERNAL_SERVER_ERROR)?
            .http_err("API authentication failed", StatusCode::INTERNAL_SERVER_ERROR)?
            .ok_or_else(invalid_key)?;
        Ok(Self { id: key.id, access: key.access })
    }
}
