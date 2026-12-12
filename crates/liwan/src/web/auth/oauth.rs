pub(crate) mod client;

use http::StatusCode;

use crate::app::core::oauth::LiwanOAuth;
use crate::web::webext::{ApiResult, AxumErrExt};

/// Run a blocking operation on the OAuth credential store.
pub(crate) async fn with_oauth<T: Send + 'static>(
    oauth: &LiwanOAuth,
    operation: impl FnOnce(LiwanOAuth) -> anyhow::Result<T> + Send + 'static,
) -> ApiResult<T> {
    let oauth = oauth.clone();
    tokio::task::spawn_blocking(move || operation(oauth))
        .await
        .http_status(StatusCode::INTERNAL_SERVER_ERROR)?
        .http_err("OAuth operation failed", StatusCode::INTERNAL_SERVER_ERROR)
}
