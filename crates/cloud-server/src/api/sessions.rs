//! Session sync ([ADR 0047]): `POST /api/v1/sessions:batch` and `POST /api/v1/sessions:delete` (bearer only), and the
//! web UI's list, `GET /api/v1/sessions` (cookie only, [ADR 0048]).
//!
//! **Batch**: at most 500 sessions (the route's body limit is 256 KiB), one result per session, in order.
//!
//! - Each item is read on its own: an item that is not a valid session (an unknown `source`, a bad time) is
//!   `rejected validation.invalid_body`. An item without a readable `local_session_id` cannot be answered, so it
//!   makes the whole request `422`.
//! - Then the time checks of [`SessionUpsert::check`] (`sessions.invalid_range`, `in_future`, `too_old`,
//!   `too_long`), then the mapping: the local game must be mapped by this device to a live user game of this user,
//!   else `not_mapped`.
//! - The rest are inserted by one `INSERT … SELECT FROM UNNEST(…) ON CONFLICT DO NOTHING RETURNING`: a returned row is
//!   `stored`, any other `duplicate`. The conflict covers `(device_id, local_session_id)` and, for imported sessions,
//!   `(user_id, local_session_id)`.
//! - A `local_session_id` that an earlier item of the same request has gets the earlier item's answer, with `stored`
//!   turned into `duplicate`: the first one wins, and the same key always means the same session.
//! - The stored visibility is `public` only when the item says `public`, the user's `default_visibility` is `public`
//!   and `private_mode_until` is unset or past (the M6 rule of [ADR 0047]).
//!
//! **Delete**: at most 500 IDs; only this device's rows go. Unknown IDs are fine.
//!
//! **List**: the user's sessions, newest first, keyset paging on `(started_at, id)`. The cursor is opaque: base64url
//! of `<started_at in Unix microseconds>.<id>`.
//!
//! [ADR 0047]: ../../../../docs/decisions/0047-session-sync-outbox-worker-batch-api-tombstones.md
//! [ADR 0048]: ../../../../docs/decisions/0048-the-m6-web-ui-games-sessions-stats-devices-consent.md

use std::collections::{HashMap, HashSet};

use axum::{
    Json,
    extract::{Query, State, rejection::QueryRejection},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use protocol::{
    SESSION_LIST_DEFAULT_LIMIT, SESSION_LIST_MAX_LIMIT, SESSIONS_BATCH_MAX_ITEMS, SessionListItem,
    SessionListPage, SessionListQuery, SessionResult, SessionSource, SessionUpsert,
    SessionsBatchResponse, TOMBSTONES_MAX_ITEMS, TombstonesRequest, TombstonesResponse, Visibility,
    WireTime, codes,
};
use serde::Deserialize;
use sqlx::Row;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    AppState,
    api::ApiJson,
    auth::{AuthDevice, AuthUser},
    error::{ApiError, FieldError},
};

/// The batch body, with each item still raw JSON, so one bad item does not fail the others.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawBatch {
    sessions: Vec<serde_json::Value>,
}

/// An item that passed every check and waits for the insert.
struct Ready {
    index: usize,
    local_session_id: Uuid,
    user_game_id: Uuid,
    started_at: OffsetDateTime,
    ended_at: OffsetDateTime,
    source: SessionSource,
    visibility: Visibility,
}

/// `POST /api/v1/sessions:batch` (bearer). See the module docs.
pub async fn batch(
    State(state): State<AppState>,
    AuthDevice(device): AuthDevice,
    ApiJson(body): ApiJson<RawBatch>,
) -> Result<Json<SessionsBatchResponse>, ApiError> {
    if body.sessions.len() > SESSIONS_BATCH_MAX_ITEMS {
        return Err(ApiError::field("sessions", FieldError::OutOfRange));
    }
    let (user_id, device_id) = (device.user.id, device.device_id);
    let now = WireTime::now();

    // Read every item; the ID first, so a bad item can still be answered.
    let mut results: Vec<Option<SessionResult>> = vec![None; body.sessions.len()];
    let mut first_index: HashMap<Uuid, usize> = HashMap::new();
    let mut repeats: Vec<(usize, usize)> = Vec::new();
    let mut checked: Vec<(usize, SessionUpsert)> = Vec::new();
    for (index, raw) in body.sessions.into_iter().enumerate() {
        let local_session_id = raw
            .get("local_session_id")
            .and_then(|value| value.as_str())
            .and_then(|text| Uuid::try_parse(text).ok())
            .ok_or_else(|| ApiError::field("local_session_id", FieldError::InvalidBody))?;
        if let Some(&first) = first_index.get(&local_session_id) {
            repeats.push((index, first));
            continue;
        }
        first_index.insert(local_session_id, index);
        let rejected = |code: &str| SessionResult::Rejected {
            local_session_id,
            code: code.to_owned(),
        };
        let Ok(session) = serde_json::from_value::<SessionUpsert>(raw) else {
            results[index] = Some(rejected(codes::VALIDATION_INVALID_BODY));
            continue;
        };
        if let Err(code) = session.check(now) {
            results[index] = Some(rejected(code));
            continue;
        }
        checked.push((index, session));
    }

    let mut conn = state.db().acquire().await?;
    // This device's mappings of the games in the batch, to live user games of this user.
    let local_games: Vec<Uuid> = checked
        .iter()
        .map(|(_, session)| session.local_game_id)
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let mappings: HashMap<Uuid, Uuid> = sqlx::query_as::<_, (Uuid, Uuid)>(
        "SELECT m.local_game_id, m.user_game_id FROM device_game_mappings m
         JOIN user_games ug ON ug.id = m.user_game_id
         WHERE m.device_id = $1 AND ug.user_id = $2 AND ug.deleted_at IS NULL AND m.local_game_id = ANY($3)",
    )
    .bind(device_id)
    .bind(user_id)
    .bind(&local_games)
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .collect();
    let may_be_public: bool = sqlx::query_scalar(
        "SELECT default_visibility = 'public' AND (private_mode_until IS NULL OR private_mode_until <= now())
         FROM users WHERE id = $1",
    )
    .bind(user_id)
    .fetch_one(&mut *conn)
    .await?;

    let mut ready = Vec::with_capacity(checked.len());
    for (index, session) in checked {
        let Some(&user_game_id) = mappings.get(&session.local_game_id) else {
            results[index] = Some(SessionResult::NotMapped {
                local_session_id: session.local_session_id,
            });
            continue;
        };
        let visibility = match session.visibility {
            Visibility::Public if may_be_public => Visibility::Public,
            _ => Visibility::Private,
        };
        ready.push(Ready {
            index,
            local_session_id: session.local_session_id,
            user_game_id,
            started_at: session.started_at.into(),
            ended_at: session.ended_at.into(),
            source: session.source,
            visibility,
        });
    }

    if !ready.is_empty() {
        let ids: Vec<Uuid> = ready.iter().map(|_| Uuid::now_v7()).collect();
        let stored: HashSet<Uuid> = sqlx::query_scalar(
            "INSERT INTO game_sessions
                (id, user_id, user_game_id, device_id, local_session_id, started_at, ended_at, source, visibility,
                 created_at)
             SELECT item.id, $1, item.user_game_id, $2, item.local_session_id, item.started_at, item.ended_at,
                    item.source, item.visibility, now()
             FROM UNNEST($3::uuid[], $4::uuid[], $5::uuid[], $6::timestamptz[], $7::timestamptz[], $8::text[],
                         $9::text[])
                  AS item (id, user_game_id, local_session_id, started_at, ended_at, source, visibility)
             ON CONFLICT DO NOTHING
             RETURNING local_session_id",
        )
        .bind(user_id)
        .bind(device_id)
        .bind(&ids)
        .bind(ready.iter().map(|r| r.user_game_id).collect::<Vec<_>>())
        .bind(ready.iter().map(|r| r.local_session_id).collect::<Vec<_>>())
        .bind(ready.iter().map(|r| r.started_at).collect::<Vec<_>>())
        .bind(ready.iter().map(|r| r.ended_at).collect::<Vec<_>>())
        .bind(ready.iter().map(|r| r.source.as_str()).collect::<Vec<_>>())
        .bind(ready.iter().map(|r| r.visibility.as_str()).collect::<Vec<_>>())
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .collect();
        for item in ready {
            let local_session_id = item.local_session_id;
            results[item.index] = Some(if stored.contains(&local_session_id) {
                SessionResult::Stored { local_session_id }
            } else {
                SessionResult::Duplicate { local_session_id }
            });
        }
    }

    for (index, first) in repeats {
        let answer = match results[first].clone() {
            Some(SessionResult::Stored { local_session_id }) => {
                SessionResult::Duplicate { local_session_id }
            }
            Some(other) => other,
            None => {
                return Err(ApiError::internal(anyhow::anyhow!(
                    "a batch item has no answer"
                )));
            }
        };
        results[index] = Some(answer);
    }
    let results = results
        .into_iter()
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| ApiError::internal(anyhow::anyhow!("a batch item has no answer")))?;
    Ok(Json(SessionsBatchResponse { results }))
}

/// `POST /api/v1/sessions:delete` (bearer): deletes this device's sessions with these IDs.
pub async fn delete(
    State(state): State<AppState>,
    AuthDevice(device): AuthDevice,
    ApiJson(body): ApiJson<TombstonesRequest>,
) -> Result<Json<TombstonesResponse>, ApiError> {
    if body.local_session_ids.len() > TOMBSTONES_MAX_ITEMS {
        return Err(ApiError::field("local_session_ids", FieldError::OutOfRange));
    }
    let deleted = sqlx::query(
        "DELETE FROM game_sessions WHERE device_id = $1 AND user_id = $2 AND local_session_id = ANY($3)",
    )
    .bind(device.device_id)
    .bind(device.user.id)
    .bind(&body.local_session_ids)
    .execute(state.db())
    .await?
    .rows_affected();
    Ok(Json(TombstonesResponse {
        deleted: u32::try_from(deleted).unwrap_or(u32::MAX),
    }))
}

fn encode_cursor(started_at: OffsetDateTime, id: Uuid) -> String {
    let micros = started_at.unix_timestamp_nanos() / 1000;
    URL_SAFE_NO_PAD.encode(format!("{micros}.{id}"))
}

fn decode_cursor(cursor: &str) -> Option<(OffsetDateTime, Uuid)> {
    let text = String::from_utf8(URL_SAFE_NO_PAD.decode(cursor).ok()?).ok()?;
    let (micros, id) = text.split_once('.')?;
    let micros: i128 = micros.parse().ok()?;
    let started_at = OffsetDateTime::from_unix_timestamp_nanos(micros.checked_mul(1000)?).ok()?;
    Some((started_at, Uuid::try_parse(id).ok()?))
}

fn wire(time: OffsetDateTime) -> Result<WireTime, ApiError> {
    WireTime::try_from(time).map_err(|error| ApiError::internal(anyhow::anyhow!("{error}")))
}

/// `GET /api/v1/sessions?user_game_id=&before=&limit=` (cookie). Another user's or a deleted user game is `404`.
pub async fn list(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    query: Result<Query<SessionListQuery>, QueryRejection>,
) -> Result<Json<SessionListPage>, ApiError> {
    let Query(query) = query.map_err(|_| ApiError::field("query", FieldError::InvalidBody))?;
    let limit = query.limit.unwrap_or(SESSION_LIST_DEFAULT_LIMIT);
    if !(1..=SESSION_LIST_MAX_LIMIT).contains(&limit) {
        return Err(ApiError::field("limit", FieldError::OutOfRange));
    }
    let before = query
        .before
        .as_deref()
        .map(|cursor| {
            decode_cursor(cursor).ok_or(ApiError::field("before", FieldError::InvalidBody))
        })
        .transpose()?;
    let user_id = user.user.id;
    let mut conn = state.db().acquire().await?;
    if let Some(user_game_id) = query.user_game_id {
        let owned: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM user_games WHERE id = $1 AND user_id = $2 AND deleted_at IS NULL)",
        )
        .bind(user_game_id)
        .bind(user_id)
        .fetch_one(&mut *conn)
        .await?;
        if !owned {
            return Err(ApiError::NotFound);
        }
    }
    let rows = sqlx::query(
        "SELECT s.id, s.user_game_id, s.device_id, s.started_at, s.ended_at, s.source, s.visibility
         FROM game_sessions s
         JOIN user_games ug ON ug.id = s.user_game_id AND ug.deleted_at IS NULL
         WHERE s.user_id = $1
           AND ($2::uuid IS NULL OR s.user_game_id = $2)
           AND ($3::timestamptz IS NULL OR (s.started_at, s.id) < ($3, $4))
         ORDER BY s.started_at DESC, s.id DESC
         LIMIT $5",
    )
    .bind(user_id)
    .bind(query.user_game_id)
    .bind(before.map(|(at, _)| at))
    .bind(before.map(|(_, id)| id))
    .bind(i64::from(limit) + 1)
    .fetch_all(&mut *conn)
    .await?;

    let more = rows.len() > limit as usize;
    let mut sessions = Vec::with_capacity(rows.len().min(limit as usize));
    let mut last = None;
    for row in rows.iter().take(limit as usize) {
        let started_at: OffsetDateTime = row.try_get("started_at")?;
        let id: Uuid = row.try_get("id")?;
        let source: String = row.try_get("source")?;
        let visibility: String = row.try_get("visibility")?;
        sessions.push(SessionListItem {
            id,
            user_game_id: row.try_get("user_game_id")?,
            device_id: row.try_get("device_id")?,
            started_at: wire(started_at)?,
            ended_at: wire(row.try_get("ended_at")?)?,
            // The columns' CHECKs allow only these values.
            source: SessionSource::parse(&source).unwrap_or(SessionSource::Tracked),
            visibility: Visibility::parse(&visibility).unwrap_or(Visibility::Private),
        });
        last = Some((started_at, id));
    }
    Ok(Json(SessionListPage {
        sessions,
        next_before: last.filter(|_| more).map(|(at, id)| encode_cursor(at, id)),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursors_round_trip_and_junk_is_refused() {
        let at = OffsetDateTime::from_unix_timestamp_nanos(1_766_000_000_123_456_000).unwrap();
        let id = Uuid::now_v7();
        assert_eq!(decode_cursor(&encode_cursor(at, id)), Some((at, id)));
        for junk in [
            "",
            "!!!",
            &URL_SAFE_NO_PAD.encode("12.not-a-uuid"),
            &URL_SAFE_NO_PAD.encode("x.y"),
        ] {
            assert_eq!(decode_cursor(junk), None, "{junk}");
        }
    }
}
