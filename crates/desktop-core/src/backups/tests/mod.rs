//! Tests of save backups: the config and its checks, the save path check (both platforms' rules
//! on every platform), the picked save folder, the backups root, the root lock, the path rules,
//! the blob store, snapshots and restores.

mod blobs;
mod config;
mod gc;
mod lock;
mod paths;
mod picked;
mod restore;
mod retention;
mod root;
mod root_move;
mod save_path;
mod snapshot;

use std::path::Path;

use tokio::sync::broadcast::Receiver;
use tokio::sync::broadcast::error::TryRecvError;

use super::save_path::KnownFolders;
use crate::Core;
use crate::events::{BackupsChanged, CoreEvent};
use crate::games::validate::Platform;
use crate::ids::GameId;

async fn core() -> Core {
    Core::open_temporary().await.expect("open")
}

/// A new temporary folder, under the temporary folder's long name ([`crate::db::temp_folder`]):
/// a CI runner's `TEMP` may hold an 8.3 short name, which the save path check refuses.
fn tempdir() -> std::io::Result<tempfile::TempDir> {
    tempfile::tempdir_in(crate::db::temp_folder())
}

/// The known folders of a test: only the home folder, which no test path is in.
fn known() -> KnownFolders {
    KnownFolders {
        platform: Platform::NATIVE,
        home: Some(if cfg!(windows) {
            r"C:\Users\nobody-gtt-test".to_owned()
        } else {
            "/home/nobody-gtt-test".to_owned()
        }),
        user_folders: Vec::new(),
        windows_folder: cfg!(windows).then(|| r"C:\Windows".to_owned()),
        shared_folders: Vec::new(),
    }
}

/// Sets a game's save folder to `path` with [`known`] folders.
async fn pick(
    core: &Core,
    game: GameId,
    path: &Path,
) -> crate::error::CoreResult<super::BackupConfig> {
    core.backups()
        .set_save_path_picked_with(game, path, known())
        .await
}

/// The `backups-changed` events sent so far, as game ids.
fn changed(rx: &mut Receiver<CoreEvent>) -> Vec<GameId> {
    let mut games = Vec::new();
    loop {
        match rx.try_recv() {
            Ok(CoreEvent::BackupsChanged(BackupsChanged { game_id })) => games.push(game_id),
            Ok(_) => {}
            Err(TryRecvError::Empty | TryRecvError::Closed) => return games,
            Err(TryRecvError::Lagged(_)) => panic!("lagged"),
        }
    }
}
