//! Session sync: the batch upsert and the tombstones ([ADR 0047]), and the session list of the web UI
//! ([ADR 0048]).
//!
//! [ADR 0047]: ../../../docs/decisions/0047-session-sync-outbox-worker-batch-api-tombstones.md
//! [ADR 0048]: ../../../docs/decisions/0048-the-m6-web-ui-games-sessions-stats-devices-consent.md

use serde::{Deserialize, Serialize};
use specta::Type;
use uuid::Uuid;

use crate::{WireTime, codes};

/// The most items of one [`SessionsBatchRequest`].
pub const SESSIONS_BATCH_MAX_ITEMS: usize = 500;

/// The most IDs of one [`TombstonesRequest`].
pub const TOMBSTONES_MAX_ITEMS: usize = 500;

/// The earliest `started_at`: `2000-01-01T00:00:00.000Z`. Earlier is `sessions.too_old`.
pub const SESSION_MIN_STARTED_AT: WireTime = match WireTime::from_unix_ms(946_684_800_000) {
    Some(t) => t,
    None => panic!("2000-01-01 is in range"),
};

/// The longest session: 7 days. Longer is `sessions.too_long`.
pub const SESSION_MAX_SECONDS: u32 = 7 * 24 * 60 * 60;

/// How far `ended_at` may be ahead of the server's clock: 5 minutes. More is `sessions.in_future`.
pub const SESSION_FUTURE_SLACK_SECONDS: u32 = 5 * 60;

/// The most sessions of one [`SessionListPage`].
pub const SESSION_LIST_MAX_LIMIT: u32 = 200;

/// The page size of the session list when the query has no `limit`.
pub const SESSION_LIST_DEFAULT_LIMIT: u32 = 50;

/// Where a session came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum SessionSource {
    /// Recorded by the tracker.
    Tracked,
    /// Added by the user.
    Manual,
    /// The v2 last session of the legacy import. Deduplicated per user by `local_session_id`.
    Imported,
}

impl SessionSource {
    /// The value as stored and sent.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tracked => "tracked",
            Self::Manual => "manual",
            Self::Imported => "imported",
        }
    }

    /// Parses [`SessionSource::as_str`]'s output.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "tracked" => Some(Self::Tracked),
            "manual" => Some(Self::Manual),
            "imported" => Some(Self::Imported),
            _ => None,
        }
    }
}

/// Who may see a session. The server stores the effective value, which can be stricter than the one sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum Visibility {
    Public,
    Private,
}

impl Visibility {
    /// The value as stored and sent.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Public => "public",
            Self::Private => "private",
        }
    }

    /// Parses [`Visibility::as_str`]'s output.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "public" => Some(Self::Public),
            "private" => Some(Self::Private),
            _ => None,
        }
    }
}

/// One ended session in a [`SessionsBatchRequest`]. Sessions are never edited: a second upsert with the same
/// `local_session_id` is a `duplicate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(deny_unknown_fields)]
pub struct SessionUpsert {
    /// The idempotency key: per device, and per user for `imported` sessions.
    pub local_session_id: Uuid,
    /// Resolved through this device's mapping; without one the answer is `not_mapped`.
    pub local_game_id: Uuid,
    pub started_at: WireTime,
    pub ended_at: WireTime,
    pub source: SessionSource,
    pub visibility: Visibility,
}

impl SessionUpsert {
    /// The server's time checks, in the order of [sync.md § Sessions]. `Err` carries the code of a
    /// [`SessionResult::Rejected`]. The desktop can run them before it sends.
    ///
    /// [sync.md § Sessions]: ../../../docs/architecture/sync.md#sessions
    pub fn check(&self, now: WireTime) -> Result<(), &'static str> {
        let (start, end) = (self.started_at.unix_ms(), self.ended_at.unix_ms());
        if end <= start {
            return Err(codes::SESSIONS_INVALID_RANGE);
        }
        if end > now.unix_ms() + i64::from(SESSION_FUTURE_SLACK_SECONDS) * 1000 {
            return Err(codes::SESSIONS_IN_FUTURE);
        }
        if start < SESSION_MIN_STARTED_AT.unix_ms() {
            return Err(codes::SESSIONS_TOO_OLD);
        }
        if end - start > i64::from(SESSION_MAX_SECONDS) * 1000 {
            return Err(codes::SESSIONS_TOO_LONG);
        }
        Ok(())
    }
}

/// `POST /api/v1/sessions:batch` (bearer): at most [`SESSIONS_BATCH_MAX_ITEMS`] sessions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(deny_unknown_fields)]
pub struct SessionsBatchRequest {
    pub sessions: Vec<SessionUpsert>,
}

/// The answer for one [`SessionUpsert`], tagged by `status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum SessionResult {
    /// Stored now. The desktop deletes the outbox row.
    Stored { local_session_id: Uuid },
    /// Stored earlier: a retry, or the same imported session from another device. The desktop deletes the row.
    Duplicate { local_session_id: Uuid },
    /// Permanent: `sessions.invalid_range`, `sessions.in_future`, `sessions.too_old`, `sessions.too_long` or
    /// `validation.invalid_body`. The desktop deletes the row and records it.
    Rejected {
        local_session_id: Uuid,
        code: String,
    },
    /// Transient: the game has no mapping on this server. The desktop keeps the row and resolves the game again.
    NotMapped { local_session_id: Uuid },
}

impl SessionResult {
    pub fn local_session_id(&self) -> Uuid {
        match self {
            Self::Stored { local_session_id }
            | Self::Duplicate { local_session_id }
            | Self::Rejected {
                local_session_id, ..
            }
            | Self::NotMapped { local_session_id } => *local_session_id,
        }
    }
}

/// The answer of `sessions:batch`: one result per session, in the order of the request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct SessionsBatchResponse {
    pub results: Vec<SessionResult>,
}

/// `POST /api/v1/sessions:delete` (bearer): at most [`TOMBSTONES_MAX_ITEMS`] IDs. Only this device's sessions are
/// deleted; unknown IDs are fine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(deny_unknown_fields)]
pub struct TombstonesRequest {
    pub local_session_ids: Vec<Uuid>,
}

/// The answer of `sessions:delete`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct TombstonesResponse {
    /// The number of sessions deleted.
    pub deleted: u32,
}

/// The query of `GET /api/v1/sessions` (cookie): newest first.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(deny_unknown_fields)]
pub struct SessionListQuery {
    /// Only this user game's sessions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub user_game_id: Option<Uuid>,
    /// The `next_before` of the previous page. Opaque: the client passes it back unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub before: Option<String>,
    /// 1 to [`SESSION_LIST_MAX_LIMIT`]; [`SESSION_LIST_DEFAULT_LIMIT`] when missing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub limit: Option<u32>,
}

/// One session in the web UI's lists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct SessionListItem {
    pub id: Uuid,
    pub user_game_id: Uuid,
    /// The device that sent it; `null` once the device row is gone.
    pub device_id: Option<Uuid>,
    pub started_at: WireTime,
    pub ended_at: WireTime,
    pub source: SessionSource,
    /// The effective visibility that the server stored.
    pub visibility: Visibility,
}

/// The answer of `GET /api/v1/sessions`: keyset paging on `started_at`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct SessionListPage {
    pub sessions: Vec<SessionListItem>,
    /// The `before` of the next (older) page; `null` on the last page.
    pub next_before: Option<String>,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn uuid(n: u8) -> Uuid {
        Uuid::from_bytes([n; 16])
    }

    fn t(s: &str) -> WireTime {
        s.parse().unwrap()
    }

    fn upsert(start: &str, end: &str) -> SessionUpsert {
        SessionUpsert {
            local_session_id: uuid(1),
            local_game_id: uuid(2),
            started_at: t(start),
            ended_at: t(end),
            source: SessionSource::Tracked,
            visibility: Visibility::Private,
        }
    }

    #[test]
    fn batch_request_has_the_documented_shape() {
        let request = SessionsBatchRequest {
            sessions: vec![upsert("2026-12-18T10:00:00Z", "2026-12-18T11:30:00.250Z")],
        };
        let value = json!({
            "sessions": [{
                "local_session_id": uuid(1).to_string(),
                "local_game_id": uuid(2).to_string(),
                "started_at": "2026-12-18T10:00:00.000Z",
                "ended_at": "2026-12-18T11:30:00.250Z",
                "source": "tracked",
                "visibility": "private",
            }],
        });
        assert_eq!(serde_json::to_value(&request).unwrap(), value);
        assert_eq!(
            serde_json::from_value::<SessionsBatchRequest>(value.clone()).unwrap(),
            request
        );

        let mut unknown_source = value.clone();
        unknown_source["sessions"][0]["source"] = json!("guessed");
        assert!(serde_json::from_value::<SessionsBatchRequest>(unknown_source).is_err());
        let mut extra = value;
        extra["sessions"][0]["seconds"] = json!(5400);
        assert!(serde_json::from_value::<SessionsBatchRequest>(extra).is_err());
    }

    #[test]
    fn session_results_are_tagged_by_status() {
        let response = SessionsBatchResponse {
            results: vec![
                SessionResult::Stored {
                    local_session_id: uuid(1),
                },
                SessionResult::Duplicate {
                    local_session_id: uuid(2),
                },
                SessionResult::Rejected {
                    local_session_id: uuid(3),
                    code: codes::SESSIONS_TOO_LONG.to_owned(),
                },
                SessionResult::NotMapped {
                    local_session_id: uuid(4),
                },
            ],
        };
        let value = json!({
            "results": [
                { "status": "stored", "local_session_id": uuid(1).to_string() },
                { "status": "duplicate", "local_session_id": uuid(2).to_string() },
                { "status": "rejected", "local_session_id": uuid(3).to_string(), "code": "sessions.too_long" },
                { "status": "not_mapped", "local_session_id": uuid(4).to_string() },
            ],
        });
        assert_eq!(serde_json::to_value(&response).unwrap(), value);
        assert_eq!(
            serde_json::from_value::<SessionsBatchResponse>(value).unwrap(),
            response
        );
        let ids: Vec<_> = response
            .results
            .iter()
            .map(SessionResult::local_session_id)
            .collect();
        assert_eq!(ids, [uuid(1), uuid(2), uuid(3), uuid(4)]);
    }

    #[test]
    fn tombstones_have_the_documented_shape() {
        let request = TombstonesRequest {
            local_session_ids: vec![uuid(1)],
        };
        let value = json!({ "local_session_ids": [uuid(1).to_string()] });
        assert_eq!(serde_json::to_value(&request).unwrap(), value);
        assert_eq!(
            serde_json::from_value::<TombstonesRequest>(value).unwrap(),
            request
        );
        assert_eq!(
            serde_json::to_value(TombstonesResponse { deleted: 3 }).unwrap(),
            json!({ "deleted": 3 })
        );
    }

    #[test]
    fn checks_follow_the_documented_limits() {
        let now = t("2026-12-18T12:00:00Z");
        assert_eq!(
            upsert("2026-12-18T10:00:00Z", "2026-12-18T11:00:00Z").check(now),
            Ok(())
        );
        assert_eq!(
            upsert("2026-12-18T10:00:00Z", "2026-12-18T10:00:00Z").check(now),
            Err(codes::SESSIONS_INVALID_RANGE)
        );
        assert_eq!(
            upsert("2026-12-18T11:00:00Z", "2026-12-18T12:05:00Z").check(now),
            Ok(())
        );
        assert_eq!(
            upsert("2026-12-18T11:00:00Z", "2026-12-18T12:05:00.001Z").check(now),
            Err(codes::SESSIONS_IN_FUTURE)
        );
        assert_eq!(
            upsert("2000-01-01T00:00:00Z", "2000-01-01T01:00:00Z").check(now),
            Ok(())
        );
        assert_eq!(
            upsert("1999-12-31T23:59:59.999Z", "2000-01-01T01:00:00Z").check(now),
            Err(codes::SESSIONS_TOO_OLD)
        );
        assert_eq!(
            upsert("2026-12-01T00:00:00Z", "2026-12-08T00:00:00Z").check(now),
            Ok(())
        );
        assert_eq!(
            upsert("2026-12-01T00:00:00Z", "2026-12-08T00:00:00.001Z").check(now),
            Err(codes::SESSIONS_TOO_LONG)
        );
    }

    #[test]
    fn session_list_shapes() {
        let query: SessionListQuery = serde_json::from_value(json!({ "limit": 20 })).unwrap();
        assert_eq!(
            query,
            SessionListQuery {
                limit: Some(20),
                ..SessionListQuery::default()
            }
        );
        assert!(serde_json::from_value::<SessionListQuery>(json!({ "after": "x" })).is_err());

        let page = SessionListPage {
            sessions: vec![SessionListItem {
                id: uuid(9),
                user_game_id: uuid(5),
                device_id: None,
                started_at: t("2026-12-18T10:00:00Z"),
                ended_at: t("2026-12-18T11:00:00Z"),
                source: SessionSource::Imported,
                visibility: Visibility::Public,
            }],
            next_before: Some("cursor".to_owned()),
        };
        let value = json!({
            "sessions": [{
                "id": uuid(9).to_string(),
                "user_game_id": uuid(5).to_string(),
                "device_id": null,
                "started_at": "2026-12-18T10:00:00.000Z",
                "ended_at": "2026-12-18T11:00:00.000Z",
                "source": "imported",
                "visibility": "public",
            }],
            "next_before": "cursor",
        });
        assert_eq!(serde_json::to_value(&page).unwrap(), value);
        assert_eq!(
            serde_json::from_value::<SessionListPage>(value).unwrap(),
            page
        );
    }

    #[test]
    fn sources_and_visibilities_round_trip() {
        for s in [
            SessionSource::Tracked,
            SessionSource::Manual,
            SessionSource::Imported,
        ] {
            assert_eq!(serde_json::to_value(s).unwrap(), json!(s.as_str()));
            assert_eq!(SessionSource::parse(s.as_str()), Some(s));
        }
        for v in [Visibility::Public, Visibility::Private] {
            assert_eq!(serde_json::to_value(v).unwrap(), json!(v.as_str()));
            assert_eq!(Visibility::parse(v.as_str()), Some(v));
        }
    }
}
