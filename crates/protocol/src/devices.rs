//! Devices: the paired desktops of a user ([ADR 0043]).
//!
//! [ADR 0043]: ../../../docs/decisions/0043-desktop-pairing-oauth-devices-token-rotation-revocation.md

use serde::{Deserialize, Serialize};
use specta::Type;
use uuid::Uuid;

use crate::{Platform, WireTime};

/// A paired desktop: `GET /api/v1/devices` (revoked ones too), `GET /api/v1/devices/me` and the answer of
/// `PATCH /api/v1/devices/{id}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct Device {
    pub id: Uuid,
    pub name: String,
    pub platform: Option<Platform>,
    pub client_version: Option<String>,
    /// Stored and shown in M6; M7 enforces it.
    pub can_upload: bool,
    /// Stored and shown in M6; M7 enforces it.
    pub can_download: bool,
    /// Written at most every 5 minutes.
    pub last_seen: Option<WireTime>,
    pub revoked_at: Option<WireTime>,
    pub created_at: WireTime,
}

/// `PATCH /api/v1/devices/{id}` (cookie). A missing field stays as it is. A revoked device is
/// `409 devices.revoked`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(deny_unknown_fields)]
pub struct DevicePatch {
    /// 1 to [`DEVICE_NAME_MAX_CHARS`](crate::DEVICE_NAME_MAX_CHARS) characters after trim and NFC.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub can_upload: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub can_download: Option<bool>,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn device_has_the_documented_shape() {
        let device = Device {
            id: Uuid::from_bytes([1; 16]),
            name: "Gaming PC".to_owned(),
            platform: Some(Platform::Windows),
            client_version: Some("3.1.0".to_owned()),
            can_upload: true,
            can_download: false,
            last_seen: None,
            revoked_at: None,
            created_at: "2026-12-18T10:00:00Z".parse().unwrap(),
        };
        let value = json!({
            "id": "01010101-0101-0101-0101-010101010101",
            "name": "Gaming PC",
            "platform": "windows",
            "client_version": "3.1.0",
            "can_upload": true,
            "can_download": false,
            "last_seen": null,
            "revoked_at": null,
            "created_at": "2026-12-18T10:00:00.000Z",
        });
        assert_eq!(serde_json::to_value(&device).unwrap(), value);
        assert_eq!(serde_json::from_value::<Device>(value).unwrap(), device);
    }

    #[test]
    fn patch_skips_missing_fields_and_refuses_unknown_ones() {
        let patch: DevicePatch = serde_json::from_value(json!({ "can_upload": false })).unwrap();
        assert_eq!(
            patch,
            DevicePatch {
                can_upload: Some(false),
                ..DevicePatch::default()
            }
        );
        assert_eq!(
            serde_json::to_value(&patch).unwrap(),
            json!({ "can_upload": false })
        );
        assert!(serde_json::from_value::<DevicePatch>(json!({ "revoked": true })).is_err());
    }
}
