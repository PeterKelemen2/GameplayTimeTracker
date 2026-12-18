//! The devices API ([ADR 0043]): the user's paired desktops, from the web UI (cookie) and from the desktop itself
//! (bearer).
//!
//! Another user's device ID, or one that does not parse, is `404`. A change to a revoked device is
//! `409 devices.revoked`. Each change writes one audit row (`device.update` with the changed fields, `device.revoke`);
//! a request that changes nothing writes none.
//!
//! [ADR 0043]: ../../../../docs/decisions/0043-desktop-pairing-oauth-devices-token-rotation-revocation.md

use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use protocol::{Device, DevicePatch};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::{
    AppState, audit,
    auth::{AuthDevice, AuthUser, validate},
    devices::{self, Changes},
    error::ApiError,
    request_context::RequestContext,
};

fn parse_id(id: &str) -> Result<Uuid, ApiError> {
    Uuid::try_parse(id).map_err(|_| ApiError::NotFound)
}

/// `GET /api/v1/devices` (cookie): the user's devices, revoked ones too, newest first.
pub async fn list(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
) -> Result<Json<Vec<Device>>, ApiError> {
    let mut conn = state.db().acquire().await?;
    Ok(Json(devices::list(&mut conn, user.user.id).await?))
}

/// `PATCH /api/v1/devices/{id} {name?, can_upload?, can_download?}` (cookie) → the device. Audit `device.update` with
/// each changed field's value before and after.
pub async fn update(
    State(state): State<AppState>,
    context: RequestContext,
    AuthUser(user): AuthUser,
    Path(id): Path<String>,
    crate::api::ApiJson(body): crate::api::ApiJson<DevicePatch>,
) -> Result<Json<Device>, ApiError> {
    let id = parse_id(&id)?;
    let name = body
        .name
        .as_deref()
        .map(validate::device_name)
        .transpose()
        .map_err(|error| ApiError::field("name", error))?;

    let mut tx = state.db().begin().await?;
    let before = devices::load_own(&mut tx, user.user.id, id, true)
        .await?
        .ok_or(ApiError::NotFound)?;
    if before.revoked_at.is_some() {
        return Err(ApiError::DeviceRevoked);
    }
    let changes = Changes {
        name: name.filter(|name| *name != before.name),
        can_upload: body.can_upload.filter(|&value| value != before.can_upload),
        can_download: body
            .can_download
            .filter(|&value| value != before.can_download),
    };
    let mut details = Map::new();
    if let Some(name) = &changes.name {
        details.insert(
            "name".into(),
            json!({ "before": before.name, "after": name }),
        );
    }
    if let Some(value) = changes.can_upload {
        details.insert(
            "can_upload".into(),
            json!({ "before": before.can_upload, "after": value }),
        );
    }
    if let Some(value) = changes.can_download {
        details.insert(
            "can_download".into(),
            json!({ "before": before.can_download, "after": value }),
        );
    }
    if details.is_empty() {
        tx.commit().await?;
        return Ok(Json(before));
    }
    devices::update(&mut tx, id, &changes).await?;
    audit::record(
        &mut tx,
        audit::Entry {
            actor_user_id: Some(user.user.id),
            action: "device.update",
            target: Some(("device", id)),
            details: Some(Value::Object(details)),
            ip: context.client_ip,
        },
    )
    .await?;
    let after = devices::load_own(&mut tx, user.user.id, id, false)
        .await?
        .ok_or(ApiError::NotFound)?;
    tx.commit().await?;
    Ok(Json(after))
}

/// Revokes one of the user's devices and its session, with the audit row when it changed anything.
async fn revoke_own(
    state: &AppState,
    context: RequestContext,
    user_id: Uuid,
    id: Uuid,
    from: &str,
) -> Result<(), ApiError> {
    let mut tx = state.db().begin().await?;
    if devices::load_own(&mut tx, user_id, id, true)
        .await?
        .is_none()
    {
        return Err(ApiError::NotFound);
    }
    if devices::revoke(&mut tx, id).await? {
        audit::record(
            &mut tx,
            audit::Entry {
                actor_user_id: Some(user_id),
                action: "device.revoke",
                target: Some(("device", id)),
                details: Some(json!({ "from": from })),
                ip: context.client_ip,
            },
        )
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// `DELETE /api/v1/devices/{id}` (cookie) → `204`. Revokes the device and its session. A device that is already
/// revoked answers `204` too, and writes no audit row.
pub async fn revoke(
    State(state): State<AppState>,
    context: RequestContext,
    AuthUser(user): AuthUser,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    let id = parse_id(&id)?;
    revoke_own(&state, context, user.user.id, id, "web").await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /api/v1/devices/me` (bearer): the calling device, with its permissions.
pub async fn me(
    State(state): State<AppState>,
    AuthDevice(device): AuthDevice,
) -> Result<Json<Device>, ApiError> {
    let mut conn = state.db().acquire().await?;
    let found = devices::load_own(&mut conn, device.user.id, device.device_id, false)
        .await?
        .ok_or(ApiError::Unauthenticated)?;
    Ok(Json(found))
}

/// `DELETE /api/v1/devices/me` (bearer) → `204`: the desktop's Disconnect. Revokes the device and its session.
pub async fn revoke_me(
    State(state): State<AppState>,
    context: RequestContext,
    AuthDevice(device): AuthDevice,
) -> Result<StatusCode, ApiError> {
    revoke_own(&state, context, device.user.id, device.device_id, "desktop").await?;
    Ok(StatusCode::NO_CONTENT)
}
