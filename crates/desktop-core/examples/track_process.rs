//! Tracks one real executable end to end on this machine: the production process source and
//! clocks, the matcher index, the state machine, the core's sink and a real database file.
//!
//! ```text
//! cargo run -p desktop-core --example track_process -- <executable> <database> [min_session_s]
//! ```
//!
//! Adds `<executable>` as a game (an `exe_name` matcher on its file name), starts tracking, and
//! waits until a session of it has started and ended. Start the executable before or while this
//! runs, and let it exit. Then prints the session row. The database stays, for `sqlite3`.
//!
//! `min_session_s` (default 5) lowers `tracking.min_session_s`; the poll interval is set to its
//! minimum, 500 ms, and the grace period to 1 s.

use std::time::Duration;

use desktop_core::events::CoreEvent;
use desktop_core::{Core, CoreConfig};
use serde_json::json;

/// How long to wait for the session to start, and then to end.
const WAIT: Duration = Duration::from_secs(300);

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let (Some(executable), Some(database)) = (args.next(), args.next()) else {
        return Err("usage: track_process <executable> <database> [min_session_s]".into());
    };
    let min_session_s: u64 = args.next().map_or(Ok(5), |s| s.parse())?;

    let core = Core::open(CoreConfig::new(&database)).await?;
    let settings = core.settings();
    settings
        .set("tracking.min_session_s", json!(min_session_s))
        .await?;
    settings
        .set("tracking.poll_interval_ms", json!(500))
        .await?;
    settings
        .set("tracking.grace_period_ms", json!(1_000))
        .await?;
    let game = core.games().create_from_path(&executable).await?;
    println!(
        "game {} ({}), matchers {:?}",
        game.name, game.id, game.matchers
    );

    let mut events = core.events().subscribe();
    core.start_tracking().await?;
    println!("tracking; waiting for a session of {}", game.name);

    let mut session = None;
    let result = tokio::time::timeout(WAIT, async {
        loop {
            match events.recv().await? {
                CoreEvent::SessionStarted(started) if started.game_id == game.id => {
                    println!("session-started {started:?}");
                    session = Some(started.session_id);
                }
                CoreEvent::SessionEnded(ended) if ended.game_id == game.id => {
                    println!("session-ended {ended:?}");
                    return Ok::<_, tokio::sync::broadcast::error::RecvError>(());
                }
                _ => {}
            }
        }
    })
    .await;
    if let Some(id) = session {
        println!("row {:?}", core.sessions().get(id).await?);
    }
    core.shutdown().await;
    match result {
        Ok(received) => Ok(received?),
        Err(_) => Err(format!("no complete session within {WAIT:?}").into()),
    }
}
