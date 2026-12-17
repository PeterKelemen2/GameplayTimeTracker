//! The root lock: in order, one waiting operation per game and kind, `backups.busy`, joins.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::*;
use crate::backups::lock::{Acquired, Admission, OperationKey, OperationKind, OperationLock};

fn key(game: GameId, kind: OperationKind) -> OperationKey {
    OperationKey::game(game, kind)
}

async fn run(lock: &OperationLock, key: OperationKey, admission: Admission) -> Acquired {
    lock.acquire(key, admission).await.expect("acquire")
}

/// Lets the spawned tasks run until they wait.
async fn settle() {
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
}

#[tokio::test]
async fn operations_run_one_at_a_time_in_order() {
    let lock = OperationLock::new();
    let order = Arc::new(Mutex::new(Vec::new()));
    let first = run(
        &lock,
        OperationKey::global(OperationKind::Gc),
        Admission::Refuse,
    )
    .await;

    let mut tasks = Vec::new();
    for i in 0..5 {
        let lock = lock.clone();
        let order = Arc::clone(&order);
        tasks.push(tokio::spawn(async move {
            let key = key(GameId::generate(), OperationKind::Snapshot);
            let acquired = lock.acquire(key, Admission::Refuse).await.expect("acquire");
            order.lock().expect("order").push(i);
            tokio::time::sleep(Duration::from_millis(1)).await;
            drop(acquired);
        }));
        // Each task waits before the next asks.
        settle().await;
    }
    assert!(
        order.lock().expect("order").is_empty(),
        "the first one holds the lock"
    );
    drop(first);
    for task in tasks {
        task.await.expect("task");
    }
    assert_eq!(*order.lock().expect("order"), [0, 1, 2, 3, 4]);
}

#[tokio::test]
async fn a_second_request_of_a_game_and_kind_is_busy() {
    let lock = OperationLock::new();
    let game = GameId::generate();
    let running = run(&lock, key(game, OperationKind::Restore), Admission::Refuse).await;
    let error = lock
        .acquire(key(game, OperationKind::Restore), Admission::Refuse)
        .await
        .expect_err("busy while it runs");
    assert_eq!(error.code(), "backups.busy");

    // Another kind, or another game, queues.
    let other = lock.clone();
    let snapshot = tokio::spawn(async move {
        other
            .acquire(key(game, OperationKind::Snapshot), Admission::Refuse)
            .await
            .map(|_| ())
    });
    settle().await;
    assert!(lock.is_pending(key(game, OperationKind::Snapshot)));
    let error = lock
        .acquire(key(game, OperationKind::Snapshot), Admission::Refuse)
        .await
        .expect_err("busy while it waits");
    assert_eq!(error.code(), "backups.busy");
    drop(running);
    snapshot.await.expect("task").expect("snapshot ran");
    assert!(!lock.is_pending(key(game, OperationKind::Snapshot)));
    assert!(!lock.is_pending(key(game, OperationKind::Restore)));
    // Free again.
    drop(run(&lock, key(game, OperationKind::Restore), Admission::Refuse).await);
}

#[tokio::test]
async fn an_auto_request_joins_the_one_that_waits() {
    let lock = OperationLock::new();
    let game = GameId::generate();
    let blocker = run(
        &lock,
        OperationKey::global(OperationKind::Move),
        Admission::Refuse,
    )
    .await;

    let waiter = lock.clone();
    let waiting = tokio::spawn(async move {
        matches!(
            waiter
                .acquire(key(game, OperationKind::Snapshot), Admission::Join)
                .await,
            Ok(Acquired::Run(_))
        )
    });
    settle().await;
    // A second auto snapshot joins it, and does nothing itself.
    assert!(matches!(
        run(&lock, key(game, OperationKind::Snapshot), Admission::Join).await,
        Acquired::Joined
    ));
    drop(blocker);
    assert!(waiting.await.expect("task"), "the first one runs");
}

#[tokio::test]
async fn an_auto_request_queues_behind_one_that_runs() {
    let lock = OperationLock::new();
    let game = GameId::generate();
    let running = run(&lock, key(game, OperationKind::Snapshot), Admission::Join).await;
    assert!(matches!(running, Acquired::Run(_)));
    let waiter = lock.clone();
    let next = tokio::spawn(async move {
        matches!(
            waiter
                .acquire(key(game, OperationKind::Snapshot), Admission::Join)
                .await,
            Ok(Acquired::Run(_))
        )
    });
    settle().await;
    // A third one joins the waiting one.
    assert!(matches!(
        run(&lock, key(game, OperationKind::Snapshot), Admission::Join).await,
        Acquired::Joined
    ));
    drop(running);
    assert!(next.await.expect("task"));
}

#[tokio::test]
async fn a_dropped_request_leaves_the_queue() {
    let lock = OperationLock::new();
    let game = GameId::generate();
    let blocker = run(
        &lock,
        OperationKey::global(OperationKind::Gc),
        Admission::Join,
    )
    .await;
    let waiter = lock.clone();
    let waiting = tokio::spawn(async move {
        let _ = waiter
            .acquire(key(game, OperationKind::Snapshot), Admission::Refuse)
            .await;
    });
    settle().await;
    assert!(lock.is_pending(key(game, OperationKind::Snapshot)));
    waiting.abort();
    let _ = waiting.await;
    assert!(!lock.is_pending(key(game, OperationKind::Snapshot)));
    // The place is free for a new request, which runs after the blocker.
    let next = lock.clone();
    let task = tokio::spawn(async move {
        next.acquire(key(game, OperationKind::Snapshot), Admission::Refuse)
            .await
            .map(|_| ())
    });
    settle().await;
    drop(blocker);
    task.await.expect("task").expect("ran");
}

#[tokio::test]
async fn the_updater_waits_for_a_running_operation_and_then_holds_the_lock() {
    let core = core().await;
    let backups = core.backups().clone();
    let game = GameId::generate();
    let restore = run(
        backups.lock(),
        key(game, OperationKind::Restore),
        Admission::Refuse,
    )
    .await;

    let waiter = backups.clone();
    let idle = tokio::spawn(async move { waiter.wait_for_idle().await });
    settle().await;
    assert!(!idle.is_finished(), "a restore runs: the updater waits");
    assert!(
        backups
            .lock()
            .is_pending(OperationKey::global(OperationKind::Update))
    );
    // A second wait is refused: one update at a time.
    let error = backups.wait_for_idle().await.expect_err("busy");
    assert_eq!(error.code(), "backups.busy");

    drop(restore);
    let idle = idle.await.expect("task").expect("idle");

    // While the updater holds the lock, a new operation waits.
    let other = backups.clone();
    let snapshot = tokio::spawn(async move {
        other
            .lock()
            .acquire(key(game, OperationKind::Snapshot), Admission::Refuse)
            .await
            .map(|_| ())
    });
    settle().await;
    assert!(!snapshot.is_finished(), "the updater holds the lock");
    drop(idle);
    snapshot.await.expect("task").expect("snapshot runs");
    assert!(
        !backups
            .lock()
            .is_pending(OperationKey::global(OperationKind::Update))
    );
}
