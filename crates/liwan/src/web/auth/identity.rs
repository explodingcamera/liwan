use http::{HeaderMap, StatusCode, header};

use crate::app::models::{Access, User};
use crate::web::RouterState;
use crate::web::webext::{ApiResult, AxumErrExt};

/// The authenticated principal behind a bearer credential.
pub(crate) enum Principal {
    ApiKey { id: String, access: Access },
    OAuth { owner: User, access: Access },
}

impl Principal {
    /// Validate a bearer credential for one resource audience.
    pub(crate) async fn bearer(app: &RouterState, headers: &HeaderMap, resource: &str) -> ApiResult<Option<Self>> {
        let token = headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split_once(' '))
            .filter(|(scheme, token)| scheme.eq_ignore_ascii_case("Bearer") && !token.is_empty())
            .map(|(_, token)| token);
        let Some(token) = token else { return Ok(None) };

        let token = token.to_owned();
        let audience = app.config.public_url(resource).http_status(StatusCode::INTERNAL_SERVER_ERROR)?;
        let app = app.app.clone();
        tokio::task::spawn_blocking(move || -> anyhow::Result<Option<Self>> {
            if let Some(key) = app.api_keys.authenticate(&token)? {
                return Ok(Some(Self::ApiKey { id: key.id, access: key.access }));
            }
            if !app.config.mcp.enabled {
                return Ok(None);
            }
            let grant = app.oauth.authenticate(&token, audience.as_str())?;
            Ok(grant.map(|grant| Self::OAuth { access: grant.access, owner: grant.owner }))
        })
        .await
        .http_status(StatusCode::INTERNAL_SERVER_ERROR)?
        .http_err("API authentication failed", StatusCode::INTERNAL_SERVER_ERROR)
    }
}
