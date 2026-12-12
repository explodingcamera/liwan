use aide::{
    UseApi,
    axum::{ApiRouter, IntoApiResponse, routing::*},
};
use axum::{Json, extract::State};
use http::StatusCode;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    app::core::{ExternalAuthProvider, ExternalAuthSettings, GroupTeamMapping},
    web::{
        RouterState,
        auth::session::Admin,
        webext::{ApiResult, AxumErrExt, http_bail},
    },
};

pub(super) fn router() -> ApiRouter<RouterState> {
    ApiRouter::new()
        .api_route("/auth/providers", get(list_providers))
        .api_route("/settings/authentication", get(get_settings).patch(update_settings))
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct ExternalAuthMetadata {
    enabled: bool,
    provider: ExternalAuthProvider,
    display_name: String,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct ExternalAuthSettingsResponse {
    enabled: bool,
    provider: ExternalAuthProvider,
    display_name: String,
    client_id: String,
    client_secret_configured: bool,
    issuer_url: Option<String>,
    allowed_domain: Option<String>,
    tenant_id: Option<String>,
    allow_user_creation: bool,
    allow_session_reuse: bool,
    default_team_id: Option<String>,
    group_team_mappings: Vec<GroupTeamMapping>,
    additional_scopes: String,
    group_claim_name: String,
    callback_url: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct UpdateExternalAuthSettings {
    enabled: Option<bool>,
    provider: Option<ExternalAuthProvider>,
    display_name: Option<String>,
    client_id: Option<String>,
    #[serde(default)]
    client_secret: Option<String>,
    #[serde(default)]
    clear_client_secret: bool,
    #[serde(default, deserialize_with = "super::present", skip_serializing_if = "Option::is_none")]
    issuer_url: Option<Option<String>>,
    #[serde(default, deserialize_with = "super::present", skip_serializing_if = "Option::is_none")]
    allowed_domain: Option<Option<String>>,
    #[serde(default, deserialize_with = "super::present", skip_serializing_if = "Option::is_none")]
    tenant_id: Option<Option<String>>,
    allow_user_creation: Option<bool>,
    allow_session_reuse: Option<bool>,
    #[serde(default, deserialize_with = "super::present", skip_serializing_if = "Option::is_none")]
    default_team_id: Option<Option<String>>,
    group_team_mappings: Option<Vec<GroupTeamMapping>>,
    additional_scopes: Option<String>,
    group_claim_name: Option<String>,
}

async fn list_providers(
    app: State<RouterState>,
) -> ApiResult<UseApi<impl IntoApiResponse, Json<ExternalAuthMetadata>>> {
    let settings = app.external_auth.settings().http_status(StatusCode::INTERNAL_SERVER_ERROR)?;
    let onboarded = app.onboarding.token().is_none();
    Ok(Json(ExternalAuthMetadata {
        enabled: settings.enabled && onboarded,
        provider: settings.provider,
        display_name: settings.display_name,
    })
    .into())
}

async fn get_settings(
    app: State<RouterState>,
    Admin(_): Admin,
) -> ApiResult<UseApi<impl IntoApiResponse, Json<ExternalAuthSettingsResponse>>> {
    let settings = app.external_auth.settings().http_status(StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(settings_response(&app, settings)).into())
}

async fn update_settings(
    app: State<RouterState>,
    Admin(_): Admin,
    Json(request): Json<UpdateExternalAuthSettings>,
) -> ApiResult<UseApi<impl IntoApiResponse, Json<ExternalAuthSettingsResponse>>> {
    if request.clear_client_secret && request.client_secret.is_some() {
        http_bail!(StatusCode::BAD_REQUEST, "clientSecret and clearClientSecret cannot both be set");
    }
    if request.client_secret.as_deref().is_some_and(|secret| secret.trim().is_empty()) {
        http_bail!(StatusCode::BAD_REQUEST, "clientSecret cannot be empty, use clearClientSecret to remove it");
    }

    let _guard = app.settings_update.lock().await;
    let existing = app.external_auth.settings().http_status(StatusCode::INTERNAL_SERVER_ERROR)?;
    let provider = request.provider.unwrap_or(existing.provider);
    let provider_changed = provider != existing.provider;
    let client_id =
        request.client_id.unwrap_or_else(|| if provider_changed { String::new() } else { existing.client_id.clone() });
    let issuer_url = request.issuer_url.unwrap_or_else(|| existing.issuer_url.clone());
    let tenant_id = request.tenant_id.unwrap_or_else(|| existing.tenant_id.clone());
    let group_team_mappings = request.group_team_mappings.unwrap_or_else(|| existing.group_team_mappings.clone());
    let same_client_registration = !provider_changed
        && client_id.trim() == existing.client_id
        && match provider {
            ExternalAuthProvider::Oidc => issuer_url.as_deref().map(str::trim) == existing.issuer_url.as_deref(),
            ExternalAuthProvider::Microsoft => {
                tenant_id.as_deref().map(str::trim).map(str::to_lowercase) == existing.tenant_id
            }
            ExternalAuthProvider::Google => true,
        };
    if !same_client_registration
        && !group_team_mappings.is_empty()
        && group_team_mappings == existing.group_team_mappings
    {
        http_bail!(StatusCode::BAD_REQUEST, "reconfigure group mappings when changing the provider registration");
    }
    let client_secret = if request.clear_client_secret {
        None
    } else if let Some(client_secret) = request.client_secret {
        Some(client_secret)
    } else if same_client_registration {
        existing.client_secret
    } else {
        None
    };
    let settings = ExternalAuthSettings {
        enabled: request.enabled.unwrap_or(existing.enabled),
        provider,
        display_name: request.display_name.unwrap_or(existing.display_name),
        client_id,
        client_secret,
        issuer_url,
        allowed_domain: request.allowed_domain.unwrap_or(existing.allowed_domain),
        tenant_id,
        allow_user_creation: request.allow_user_creation.unwrap_or(existing.allow_user_creation),
        allow_session_reuse: request.allow_session_reuse.unwrap_or(existing.allow_session_reuse),
        default_team_id: request.default_team_id.unwrap_or(existing.default_team_id),
        group_team_mappings,
        additional_scopes: request.additional_scopes.unwrap_or(existing.additional_scopes),
        group_claim_name: request.group_claim_name.unwrap_or(existing.group_claim_name),
    };
    if let Err(error) = app.external_auth.update_settings(&settings).await {
        tracing::debug!(%error, "external authentication settings validation failed");
        http_bail!(StatusCode::BAD_REQUEST, "{error}");
    }
    let settings = app.external_auth.settings().http_status(StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(settings_response(&app, settings)).into())
}

fn settings_response(app: &RouterState, settings: ExternalAuthSettings) -> ExternalAuthSettingsResponse {
    let callback_url = app.external_auth.callback_url().to_string();
    ExternalAuthSettingsResponse {
        enabled: settings.enabled,
        provider: settings.provider,
        display_name: settings.display_name,
        client_id: settings.client_id,
        client_secret_configured: settings.client_secret.is_some(),
        issuer_url: settings.issuer_url,
        allowed_domain: settings.allowed_domain,
        tenant_id: settings.tenant_id,
        allow_user_creation: settings.allow_user_creation,
        allow_session_reuse: settings.allow_session_reuse,
        default_team_id: settings.default_team_id,
        group_team_mappings: settings.group_team_mappings,
        additional_scopes: settings.additional_scopes,
        group_claim_name: settings.group_claim_name,
        callback_url,
    }
}
