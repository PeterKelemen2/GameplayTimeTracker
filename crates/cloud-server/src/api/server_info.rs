//! `GET /api/v1/server-info`: public facts about the server ([ADR 0039]).
//!
//! [ADR 0039]: ../../../../docs/decisions/0039-http-hardening-headers-limits-proxies-rate-limits.md

use axum::{Json, extract::State};
use protocol::{API_VERSION, MIN_DESKTOP_VERSION, ServerInfo};

use crate::{AppState, error::ApiError, request_context::RequestContext, settings, users};

/// `GET /api/v1/server-info`. No login. `tls` is this request's TLS status.
pub async fn get(
    State(state): State<AppState>,
    context: RequestContext,
) -> Result<Json<ServerInfo>, ApiError> {
    let mut conn = state.db().acquire().await?;
    let registration_mode = settings::registration_mode(&mut conn).await?;
    let setup_required = users::none_exist(&mut conn).await?;
    Ok(Json(ServerInfo {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        min_desktop_version: MIN_DESKTOP_VERSION.to_owned(),
        registration_mode,
        tls: context.tls,
        sgdb_proxy: state.sgdb().is_some(),
        setup_required,
        api_version: API_VERSION,
    }))
}
