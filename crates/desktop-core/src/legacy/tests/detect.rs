//! `legacy_detect` and the offer: counts, and the two internal keys.

use super::*;

#[tokio::test]
async fn the_offer_shows_until_an_import_runs() {
    let core = core().await;
    let dir = case("ordinary");
    let found = core
        .legacy()
        .detect_in(dir.path().to_owned())
        .await
        .expect("detect")
        .expect("found");
    assert!(found.supported && found.has_settings && found.show_offer);
    assert_eq!(found.games, 3);
    assert_eq!(found.total_seconds, 148_629 + 3 * 3600 + 12 * 60 + 40);
    assert_eq!(found.imported_at, None);
    // Detecting writes nothing.
    assert!(core.games().list().await.expect("list").is_empty());

    import(&core, &dir, Platform::Unix).await;
    let found = core
        .legacy()
        .detect_in(dir.path().to_owned())
        .await
        .expect("detect")
        .expect("found");
    assert_eq!(found.imported_at, Some(NOW));
    assert!(!found.show_offer);
    // The files are not read once the offer will not show.
    assert!(!found.supported && !found.has_settings);
    assert_eq!((found.games, found.total_seconds), (0, 0));
}

#[tokio::test]
async fn not_now_hides_the_offer_for_good() {
    let core = core().await;
    let dir = case("ordinary");
    core.legacy().dismiss_offer().await.expect("dismiss");
    let found = core
        .legacy()
        .detect_in(dir.path().to_owned())
        .await
        .expect("detect")
        .expect("found");
    assert!(found.offer_dismissed_at.is_some());
    assert!(!found.show_offer);
    assert!(!found.supported && !found.has_settings);
    assert_eq!((found.games, found.total_seconds), (0, 0));
    // The import by hand still works.
    let summary = import(&core, &dir, Platform::Unix).await;
    assert_eq!(summary.games.len(), 3);
}

/// The library calls `legacy_detect` on every load: after a dismissal (or an import) the folder is
/// not looked at. Were it read, a folder without `data.json` would give `None`.
#[tokio::test]
async fn a_hidden_offer_reads_no_file() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    assert_eq!(
        core.legacy()
            .detect_in(dir.path().to_owned())
            .await
            .expect("detect"),
        None
    );
    core.legacy().dismiss_offer().await.expect("dismiss");
    let found = core
        .legacy()
        .detect_in(dir.path().to_owned())
        .await
        .expect("detect")
        .expect("not read, so not missing");
    assert!(!found.show_offer && !found.supported);
    assert_eq!(found.games, 0);
}

#[tokio::test]
async fn nothing_is_detected_without_data_json() {
    let core = core().await;
    let dir = folder(None, Some(&fixture("ordinary/settings.json")));
    assert_eq!(
        core.legacy()
            .detect_in(dir.path().to_owned())
            .await
            .expect("detect"),
        None
    );
    if !cfg!(windows) {
        assert_eq!(core.legacy().detect().await.expect("detect"), None);
        assert_eq!(
            error_code(core.legacy().plan_detected().await),
            "legacy.not_found"
        );
    }
}

#[tokio::test]
async fn data_of_another_version_is_detected_as_unsupported() {
    let core = core().await;
    for data in [fixture("v1/data.json"), fixture("hostile/truncated.json")] {
        let dir = folder(Some(&data), None);
        let found = core
            .legacy()
            .detect_in(dir.path().to_owned())
            .await
            .expect("detect")
            .expect("found");
        assert!(!found.supported);
        assert!(!found.has_settings);
        assert_eq!((found.games, found.total_seconds), (0, 0));
    }
}
