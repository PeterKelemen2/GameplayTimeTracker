//! Retention: the pure policy function (a table of every rule and edge), and its runs after a
//! snapshot and in the daily job.

use std::time::Duration;

use serde_json::json;
use sha2::Digest as _;
use uuid::Uuid;

use super::*;
use crate::backups::retention::{Policy, RetainedSnapshot, to_delete};
use crate::backups::{KeepRule, SnapshotTrigger};
use crate::db::testing::insert_game;
use crate::ids::SnapshotId;

use SnapshotTrigger::{Auto as A, Manual as M, PreRestore as P};

const DAY: i64 = 24 * 60 * 60 * 1000;
const NOW: i64 = 1_000 * DAY;

const NONE: Policy = Policy {
    keep_last: None,
    keep_days: None,
    rule: KeepRule::Or,
};

const fn policy(keep_last: Option<i64>, keep_days: Option<i64>, rule: KeepRule) -> Policy {
    Policy {
        keep_last,
        keep_days,
        rule,
    }
}

/// The default auto policy: newer than 30 days.
const AUTO_DEFAULT: Policy = policy(None, Some(30), KeepRule::Or);

fn id(n: u128) -> SnapshotId {
    SnapshotId::from_uuid(Uuid::from_u128(n))
}

/// `(id, trigger, created_at)`.
fn snaps(list: &[(u128, SnapshotTrigger, i64)]) -> Vec<RetainedSnapshot> {
    list.iter()
        .map(|&(n, trigger, created_at)| RetainedSnapshot {
            id: id(n),
            trigger,
            created_at,
        })
        .collect()
}

/// `days` days before [`NOW`].
const fn ago(days: i64) -> i64 {
    NOW - days * DAY
}

struct Case {
    name: &'static str,
    snapshots: Vec<(u128, SnapshotTrigger, i64)>,
    auto: Policy,
    manual: Policy,
    /// The deleted IDs, in any order.
    deleted: Vec<u128>,
}

#[test]
#[allow(clippy::too_many_lines)]
fn the_policies_delete_exactly_what_adr_0029_says() {
    let cases = vec![
        Case {
            name: "no snapshots",
            snapshots: vec![],
            auto: AUTO_DEFAULT,
            manual: NONE,
            deleted: vec![],
        },
        Case {
            name: "defaults: auto older than 30 days goes, manual stays",
            snapshots: vec![
                (1, A, ago(1)),
                (2, A, ago(31)),
                (3, A, ago(40)),
                (4, M, ago(100)),
                (5, P, ago(200)),
            ],
            auto: AUTO_DEFAULT,
            manual: NONE,
            deleted: vec![2, 3],
        },
        Case {
            name: "no limits: nothing",
            snapshots: vec![(1, A, ago(1)), (2, A, ago(500)), (3, M, ago(900))],
            auto: NONE,
            manual: policy(None, None, KeepRule::And),
            deleted: vec![],
        },
        Case {
            name: "keep_last only, rule and: the rule has no effect",
            snapshots: vec![
                (1, A, ago(1)),
                (2, A, ago(2)),
                (3, A, ago(3)),
                (4, A, ago(4)),
            ],
            auto: policy(Some(2), None, KeepRule::And),
            manual: NONE,
            deleted: vec![3, 4],
        },
        Case {
            name: "keep_last only, rule or",
            snapshots: vec![
                (1, A, ago(1)),
                (2, A, ago(2)),
                (3, A, ago(3)),
                (4, A, ago(4)),
            ],
            auto: policy(Some(2), None, KeepRule::Or),
            manual: NONE,
            deleted: vec![3, 4],
        },
        Case {
            name: "keep_days only, rule and: the rule has no effect",
            snapshots: vec![(1, A, ago(1)), (2, A, ago(6)), (3, A, ago(10))],
            auto: policy(None, Some(5), KeepRule::And),
            manual: NONE,
            deleted: vec![2, 3],
        },
        Case {
            name: "or: newest N or newer than X days",
            snapshots: vec![
                (1, A, ago(1)),
                (2, A, ago(2)),
                (3, A, ago(6)),
                (4, A, ago(10)),
            ],
            auto: policy(Some(1), Some(5), KeepRule::Or),
            manual: NONE,
            deleted: vec![3, 4],
        },
        Case {
            name: "or: N keeps old ones that the days would delete",
            snapshots: vec![(1, A, ago(10)), (2, A, ago(20)), (3, A, ago(30))],
            auto: policy(Some(2), Some(5), KeepRule::Or),
            manual: NONE,
            deleted: vec![3],
        },
        Case {
            name: "and: newest N and newer than X days",
            snapshots: vec![(1, A, ago(1)), (2, A, ago(2)), (3, A, ago(6))],
            auto: policy(Some(1), Some(5), KeepRule::And),
            manual: NONE,
            deleted: vec![2, 3],
        },
        Case {
            name: "and: the days delete among the newest N",
            snapshots: vec![(1, M, ago(1)), (2, A, ago(2)), (3, A, ago(9))],
            auto: policy(Some(5), Some(5), KeepRule::And),
            manual: NONE,
            deleted: vec![3],
        },
        Case {
            name: "the newest snapshot of the game is never deleted",
            snapshots: vec![(1, A, ago(100)), (2, A, ago(200))],
            auto: AUTO_DEFAULT,
            manual: NONE,
            deleted: vec![2],
        },
        Case {
            name: "the newest survives an and-rule that keeps nothing else",
            snapshots: vec![(1, A, ago(50))],
            auto: policy(Some(1), Some(1), KeepRule::And),
            manual: NONE,
            deleted: vec![],
        },
        Case {
            name: "the newest over all triggers: a newer manual one lets old autos go",
            snapshots: vec![(1, M, ago(1)), (2, A, ago(100)), (3, A, ago(200))],
            auto: AUTO_DEFAULT,
            manual: NONE,
            deleted: vec![2, 3],
        },
        Case {
            name: "the newest is a manual one that its own policy would delete",
            snapshots: vec![(1, M, ago(90)), (2, M, ago(95)), (3, A, ago(100))],
            auto: AUTO_DEFAULT,
            manual: policy(None, Some(7), KeepRule::Or),
            deleted: vec![2, 3],
        },
        Case {
            name: "a future created_at counts as new",
            snapshots: vec![(1, A, NOW + 3 * DAY), (2, A, ago(1)), (3, A, ago(3))],
            auto: policy(None, Some(2), KeepRule::Or),
            manual: NONE,
            deleted: vec![3],
        },
        Case {
            name: "a future created_at is the newest for keep_last",
            snapshots: vec![(1, A, NOW + DAY), (2, A, ago(1)), (3, M, ago(2))],
            auto: policy(Some(1), None, KeepRule::Or),
            manual: NONE,
            deleted: vec![2],
        },
        Case {
            name: "exactly X days old is not newer than X days",
            snapshots: vec![(1, A, ago(1)), (2, A, ago(5)), (3, A, ago(5) + 1)],
            auto: policy(None, Some(5), KeepRule::Or),
            manual: NONE,
            deleted: vec![2],
        },
        Case {
            name: "pre_restore is under the manual policy",
            snapshots: vec![
                (1, M, ago(1)),
                (2, P, ago(2)),
                (3, M, ago(3)),
                (4, A, ago(4)),
            ],
            auto: NONE,
            manual: policy(Some(1), None, KeepRule::Or),
            deleted: vec![2, 3],
        },
        Case {
            name: "the auto policy does not touch pre_restore",
            snapshots: vec![
                (1, A, ago(1)),
                (2, P, ago(50)),
                (3, P, ago(60)),
                (4, A, ago(70)),
            ],
            auto: policy(Some(1), None, KeepRule::Or),
            manual: NONE,
            deleted: vec![4],
        },
        Case {
            name: "each policy counts its own snapshots",
            snapshots: vec![
                (1, A, ago(1)),
                (2, M, ago(2)),
                (3, A, ago(3)),
                (4, M, ago(4)),
                (5, P, ago(5)),
            ],
            auto: policy(Some(1), None, KeepRule::Or),
            manual: policy(Some(2), None, KeepRule::Or),
            deleted: vec![3, 5],
        },
        Case {
            name: "ties in created_at are broken by ID: the larger ID is newer",
            snapshots: vec![
                (1, M, ago(0)),
                (7, A, ago(3)),
                (9, A, ago(3)),
                (8, A, ago(3)),
            ],
            auto: policy(Some(1), None, KeepRule::Or),
            manual: NONE,
            deleted: vec![7, 8],
        },
        Case {
            name: "a tie for the newest of the game: the larger ID stays",
            snapshots: vec![(2, A, ago(40)), (5, A, ago(40))],
            auto: AUTO_DEFAULT,
            manual: NONE,
            deleted: vec![2],
        },
        Case {
            name: "the largest limits",
            snapshots: vec![(1, A, ago(3650) + 1), (2, A, ago(3651))],
            auto: policy(Some(1000), Some(3650), KeepRule::And),
            manual: NONE,
            deleted: vec![2],
        },
    ];
    for case in cases {
        let mut deleted = to_delete(&snaps(&case.snapshots), case.auto, case.manual, NOW);
        deleted.sort();
        let mut expected: Vec<SnapshotId> = case.deleted.iter().map(|&n| id(n)).collect();
        expected.sort();
        assert_eq!(deleted, expected, "{}", case.name);
    }
}

#[test]
fn the_order_of_the_input_does_not_matter() {
    let list = [
        (1, A, ago(1)),
        (2, A, ago(2)),
        (3, M, ago(3)),
        (4, A, ago(40)),
        (5, P, ago(41)),
    ];
    let manual = policy(Some(1), None, KeepRule::Or);
    let mut forward = to_delete(&snaps(&list), AUTO_DEFAULT, manual, NOW);
    let mut reversed = list.to_vec();
    reversed.reverse();
    let mut backward = to_delete(&snaps(&reversed), AUTO_DEFAULT, manual, NOW);
    forward.sort();
    backward.sort();
    assert_eq!(forward, backward);
    assert_eq!(forward, vec![id(4), id(5)]);
}

fn write(folder: &Path, relative: &str, content: &[u8]) {
    std::fs::write(folder.join(relative), content).expect("write");
}

/// The IDs of a game's snapshots, newest first.
async fn snapshot_ids(core: &Core, game: GameId) -> Vec<SnapshotId> {
    core.backups()
        .snapshots_list(game)
        .await
        .expect("list")
        .into_iter()
        .map(|s| s.id)
        .collect()
}

/// Makes a snapshot `days` older and gives it `trigger`.
async fn age_snapshot(core: &Core, id: SnapshotId, days: i64, trigger: &str) {
    sqlx::query(
        "UPDATE backup_snapshot SET created_at = created_at - ?1, trigger = ?2 WHERE id = ?3",
    )
    .bind(days * DAY)
    .bind(trigger)
    .bind(id)
    .execute(core.pool())
    .await
    .expect("age");
}

async fn blob_count(core: &Core) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM backup_blob")
        .fetch_one(core.pool())
        .await
        .expect("count")
}

#[tokio::test]
async fn retention_runs_after_each_snapshot_of_the_game() {
    let core = core().await;
    let saves = super::tempdir().expect("tempdir");
    let game = insert_game(&core, "Game").await;
    pick(&core, game, saves.path()).await.expect("pick");
    core.backups()
        .config_update_unconfirmed(
            game,
            serde_json::from_value(json!({ "manual_keep_last": 2 })).expect("patch"),
        )
        .await
        .expect("update");
    let mut rx = core.events().subscribe();
    for content in [b"one", b"two", b"thr"] {
        write(saves.path(), "slot.sav", content);
        core.backups()
            .snapshot_create(game, None)
            .await
            .expect("snapshot");
    }
    assert_eq!(snapshot_ids(&core, game).await.len(), 2, "the oldest went");
    // One `backups-changed` for each snapshot, and one for the retention delete.
    assert_eq!(changed(&mut rx), vec![game; 4]);
    // The blob of the first content went with GC step 1.
    assert_eq!(blob_count(&core).await, 2);
    let root = core.backups().root().await.expect("root");
    let first = crate::backups::blobs::hex(&sha2::Sha256::digest(b"one"));
    assert!(!root.blobs().join(&first[..2]).join(&first).exists());
}

#[tokio::test]
async fn retention_after_a_snapshot_leaves_other_games_alone() {
    let core = core().await;
    let saves_a = super::tempdir().expect("tempdir");
    let saves_b = super::tempdir().expect("tempdir");
    let a = insert_game(&core, "A").await;
    let b = insert_game(&core, "B").await;
    for (game, saves) in [(a, &saves_a), (b, &saves_b)] {
        pick(&core, game, saves.path()).await.expect("pick");
        write(saves.path(), "s.sav", b"x");
    }
    // B has two old auto snapshots that its policy would delete.
    let mut ids = Vec::new();
    for _ in 0..2 {
        let created = core
            .backups()
            .snapshot_create(b, None)
            .await
            .expect("snapshot");
        ids.push(created.snapshot.id);
    }
    for id in ids {
        age_snapshot(&core, id, 100, "auto").await;
    }
    core.backups()
        .snapshot_create(a, None)
        .await
        .expect("snapshot");
    assert_eq!(snapshot_ids(&core, b).await.len(), 2);
}

/// Two games with three old auto snapshots each, the second one soft-deleted.
async fn two_games_with_old_snapshots(core: &Core) -> (GameId, GameId, tempfile::TempDir) {
    let saves = super::tempdir().expect("tempdir");
    let live = insert_game(core, "Live").await;
    let gone = insert_game(core, "Gone").await;
    for (game, name) in [(live, "live"), (gone, "gone")] {
        let folder = saves.path().join(name);
        std::fs::create_dir(&folder).expect("mkdir");
        pick(core, game, &folder).await.expect("pick");
        let mut ids = Vec::new();
        for content in [name.as_bytes(), b"2", b"3"] {
            write(&folder, "s.sav", content);
            let created = core
                .backups()
                .snapshot_create(game, None)
                .await
                .expect("snapshot");
            ids.push(created.snapshot.id);
        }
        // Aged after all three exist, so the runs after each snapshot delete nothing.
        for id in ids {
            age_snapshot(core, id, 60, "auto").await;
        }
    }
    sqlx::query("UPDATE game SET is_deleted = 1 WHERE id = ?1")
        .bind(gone)
        .execute(core.pool())
        .await
        .expect("soft delete");
    (live, gone, saves)
}

#[tokio::test]
async fn the_daily_run_covers_every_game_and_soft_deleted_ones() {
    let core = core().await;
    let (live, gone, _saves) = two_games_with_old_snapshots(&core).await;
    // "live", "gone", "2", "3".
    assert_eq!(blob_count(&core).await, 4);
    core.backups().daily_run().await;
    assert_eq!(snapshot_ids(&core, live).await.len(), 1, "the newest stays");
    assert_eq!(
        snapshot_ids(&core, gone).await.len(),
        1,
        "a deleted game's policies run"
    );
    assert_eq!(
        blob_count(&core).await,
        1,
        "both newest snapshots hold \"3\""
    );
}

#[tokio::test]
async fn a_game_without_a_config_keeps_its_snapshots() {
    let core = core().await;
    let (live, _, _saves) = two_games_with_old_snapshots(&core).await;
    core.backups().config_clear(live).await.expect("clear");
    core.backups().daily_run().await;
    assert_eq!(snapshot_ids(&core, live).await.len(), 3);
}

#[tokio::test]
async fn the_daily_job_runs_after_its_first_delay() {
    let core = core().await;
    let (live, _, _saves) = two_games_with_old_snapshots(&core).await;
    core.backups()
        .start_daily(Duration::from_millis(20), Duration::from_secs(3600));
    for _ in 0..250 {
        if snapshot_ids(&core, live).await.len() == 1 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the daily job did not run");
}

#[tokio::test]
async fn stop_ends_the_daily_job() {
    let core = core().await;
    let (live, _, _saves) = two_games_with_old_snapshots(&core).await;
    core.backups()
        .start_daily(Duration::from_millis(100), Duration::from_millis(100));
    core.backups().stop();
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(snapshot_ids(&core, live).await.len(), 3);
}

// ---------------------------------------------------------------------------------------------
// A stricter retention needs the native confirmation (M4 of the security review)
// ---------------------------------------------------------------------------------------------

#[test]
fn stricter_policies_are_the_ones_that_can_delete_more() {
    use crate::backups::retention::is_stricter;
    use KeepRule::{And, Or};
    let p = policy;
    for (name, old, new) in [
        ("a count limit added", NONE, p(Some(1000), None, Or)),
        ("a days limit added", NONE, p(None, Some(3650), Or)),
        (
            "a second limit added with and",
            p(Some(5), None, Or),
            p(Some(5), Some(30), And),
        ),
        ("a lower count", p(Some(10), None, Or), p(Some(9), None, Or)),
        ("a count of 1", p(Some(10), None, Or), p(Some(1), None, Or)),
        ("lower days", p(None, Some(30), Or), p(None, Some(29), Or)),
        (
            "lower days with both",
            p(Some(5), Some(30), And),
            p(Some(5), Some(7), And),
        ),
        (
            "or became and",
            p(Some(5), Some(30), Or),
            p(Some(5), Some(30), And),
        ),
        (
            "a limit taken away from or",
            p(Some(5), Some(30), Or),
            p(Some(5), None, Or),
        ),
        (
            "the other one taken away",
            p(Some(5), Some(30), Or),
            p(None, Some(30), Or),
        ),
        (
            "a higher count but and",
            p(Some(5), Some(30), Or),
            p(Some(50), Some(30), And),
        ),
    ] {
        assert!(is_stricter(old, new), "{name}");
    }
    for (name, old, new) in [
        ("no change", AUTO_DEFAULT, AUTO_DEFAULT),
        (
            "no change with both",
            p(Some(5), Some(30), And),
            p(Some(5), Some(30), And),
        ),
        ("every limit taken away", p(Some(5), Some(30), And), NONE),
        // With `or`, a second limit keeps more snapshots, never fewer.
        (
            "a second limit added with or",
            p(Some(5), None, Or),
            p(Some(5), Some(30), Or),
        ),
        ("a higher count", p(Some(5), None, Or), p(Some(6), None, Or)),
        ("more days", p(None, Some(30), Or), p(None, Some(31), Or)),
        (
            "and became or",
            p(Some(5), Some(30), And),
            p(Some(5), Some(30), Or),
        ),
        (
            "a limit taken away from and",
            p(Some(5), Some(30), And),
            p(Some(5), None, And),
        ),
        // With one limit the rule has no effect.
        (
            "the rule alone, one limit",
            p(Some(5), None, Or),
            p(Some(5), None, And),
        ),
        ("the rule alone, no limit", NONE, p(None, None, And)),
    ] {
        assert!(!is_stricter(old, new), "{name}");
    }
}

#[test]
fn policies_are_described_in_words() {
    use crate::backups::retention::describe;
    use KeepRule::{And, Or};
    assert_eq!(describe(NONE), "keep every snapshot");
    assert_eq!(
        describe(policy(Some(1), None, Or)),
        "keep the newest 1 snapshot"
    );
    assert_eq!(
        describe(policy(None, Some(30), And)),
        "keep the snapshots of the last 30 days"
    );
    assert_eq!(
        describe(policy(Some(5), Some(1), Or)),
        "keep the newest 5 snapshots, and every snapshot of the last 1 day"
    );
    assert_eq!(
        describe(policy(Some(5), Some(7), And)),
        "keep the newest 5 snapshots, but only those of the last 7 days"
    );
}

/// Answers every confirmation with `answer`, and keeps the requests.
struct Answer {
    answer: crate::launcher::Confirmation,
    asked: std::sync::Mutex<Vec<crate::backups::BackupConfirmRequest>>,
}

impl Answer {
    fn new(answer: crate::launcher::Confirmation) -> Self {
        Self {
            answer,
            asked: std::sync::Mutex::default(),
        }
    }

    fn asked(&self) -> Vec<crate::backups::BackupConfirmRequest> {
        self.asked.lock().expect("lock").clone()
    }
}

impl crate::backups::BackupConfirmer for Answer {
    async fn confirm(
        &self,
        request: &crate::backups::BackupConfirmRequest,
    ) -> crate::launcher::Confirmation {
        self.asked.lock().expect("lock").push(request.clone());
        self.answer
    }
}

/// A game with three manual snapshots (the default manual policy keeps all of them).
async fn game_with_three_manual_snapshots(core: &Core) -> (GameId, tempfile::TempDir) {
    let saves = super::tempdir().expect("tempdir");
    let game = insert_game(core, "Hades").await;
    pick(core, game, saves.path()).await.expect("pick");
    for content in [b"1", b"2", b"3"] {
        write(saves.path(), "s.sav", content);
        core.backups()
            .snapshot_create(game, None)
            .await
            .expect("snapshot");
    }
    (game, saves)
}

fn patch(value: serde_json::Value) -> crate::backups::BackupConfigPatch {
    serde_json::from_value(value).expect("patch")
}

#[tokio::test]
async fn a_stricter_retention_asks_first_and_a_no_changes_nothing() {
    use crate::backups::ConfigUpdateOutcome;
    use crate::launcher::Confirmation;
    let core = core().await;
    let (game, _saves) = game_with_three_manual_snapshots(&core).await;
    let before = core
        .backups()
        .config_get(game)
        .await
        .expect("get")
        .expect("config");

    for answer in [Confirmation::Declined] {
        let dialog = Answer::new(answer);
        let outcome = core
            .backups()
            .config_update(game, patch(json!({ "manual_keep_last": 1 })), &dialog)
            .await
            .expect("update");
        assert_eq!(outcome, ConfigUpdateOutcome::Declined);
        let asked = dialog.asked();
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0].title, "Keep fewer snapshots?");
        assert_eq!(asked[0].approve, "Change");
        let lines: Vec<&str> = asked[0].message.lines().collect();
        assert!(lines.contains(
            &"Manual and before-restore snapshots: keep every snapshot → keep the newest 1 snapshot"
        ), "{lines:?}");
        assert!(!asked[0].message.contains("Automatic snapshots"));
        assert!(
            lines
                .iter()
                .any(|l| l.starts_with("Snapshots deleted at the next clean-up: 2 ")),
            "{lines:?}"
        );
        assert_eq!(lines.last(), Some(&"Game: Hades"));
    }
    assert_eq!(
        core.backups().config_get(game).await.expect("get"),
        Some(before.clone()),
        "nothing changed"
    );
    assert_eq!(snapshot_ids(&core, game).await.len(), 3);

    let dialog = Answer::new(Confirmation::Approved);
    let outcome = core
        .backups()
        .config_update(game, patch(json!({ "manual_keep_last": 1 })), &dialog)
        .await
        .expect("update");
    let ConfigUpdateOutcome::Updated(config) = outcome else {
        panic!("not updated");
    };
    assert_eq!(config.manual_keep_last, Some(1));
    assert_eq!(dialog.asked().len(), 1);
}

#[tokio::test]
async fn other_changes_and_looser_retention_need_no_dialog() {
    use crate::backups::ConfigUpdateOutcome;
    use crate::launcher::Confirmation;
    let core = core().await;
    let (game, _saves) = game_with_three_manual_snapshots(&core).await;
    let dialog = Answer::new(Confirmation::Declined);
    for change in [
        json!({ "min_session_minutes": 5, "include_globs": ["*.sav"] }),
        json!({ "auto_keep_days": 60 }),
        json!({ "auto_keep_days": null }),
        json!({ "auto_keep_rule": "and" }),
    ] {
        let outcome = core
            .backups()
            .config_update(game, patch(change.clone()), &dialog)
            .await
            .expect("update");
        assert!(
            matches!(outcome, ConfigUpdateOutcome::Updated(_)),
            "{change}"
        );
    }
    assert!(dialog.asked().is_empty());
    // A bad value fails before any dialog.
    let error = core
        .backups()
        .config_update(game, patch(json!({ "manual_keep_last": 0 })), &dialog)
        .await
        .expect_err("out of range");
    assert_eq!(error.code(), "validation.invalid");
    assert!(dialog.asked().is_empty());
}

/// A stricter policy that deletes nothing of today's snapshots says so, and that it deletes
/// more over time.
#[tokio::test]
async fn a_stricter_retention_that_deletes_nothing_now_says_so() {
    use crate::launcher::Confirmation;
    let core = core().await;
    let (game, _saves) = game_with_three_manual_snapshots(&core).await;
    let dialog = Answer::new(Confirmation::Declined);
    core.backups()
        .config_update(game, patch(json!({ "manual_keep_days": 7 })), &dialog)
        .await
        .expect("update");
    let message = &dialog.asked()[0].message;
    assert!(
        message.contains(
            "Snapshots deleted now: none. The new settings delete more snapshots over time."
        ),
        "{message}"
    );
}
