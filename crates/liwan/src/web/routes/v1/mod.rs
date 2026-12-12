mod events;

use aide::axum::ApiRouter;
use http::{HeaderValue, header};
use tower_http::set_header::SetResponseHeaderLayer;

use crate::web::RouterState;

pub(in crate::web) fn router() -> ApiRouter<RouterState> {
    events::router().layer(SetResponseHeaderLayer::if_not_present(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    ))
}
