//! Tests of the asset pipeline: hostile files (`files`), and the service over a real in-memory
//! database, a temporary images folder and a fake SteamGridDB (here).

mod files;
mod fixtures;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use sgdb::{AssetKind, SgdbError};
use tempfile::TempDir;
use tokio::sync::broadcast::Receiver;

use self::fixtures::*;
use super::*;
use crate::Core;
use crate::events::CoreEvent;
use crate::games::GameDetail;
use crate::secrets::SecretInput;

struct Fixture {
    core: Core,
    images: TempDir,
    files: TempDir,
}

async fn fixture() -> Fixture {
    let images = tempfile::tempdir().expect("images");
    let core = Core::open_temporary_with_images(images.path())
        .await
        .expect("open core");
    Fixture {
        core,
        images,
        files: tempfile::tempdir().expect("files"),
    }
}

impl Fixture {
    fn write(&self, name: &str, bytes: &[u8]) -> String {
        let path = self.files.path().join(name);
        std::fs::write(&path, bytes).expect("write");
        path.to_str().expect("utf-8").to_owned()
    }

    /// A game added from a PE file whose icon is `side`×`side`.
    async fn game_with_exe(&self, name: &str, side: u32) -> GameDetail {
        let exe = self.write(
            &format!("{name}.exe"),
            &pe(&[PeGroup {
                id: 1,
                icons: vec![PeIcon::png(1, side)],
            }]),
        );
        self.core
            .games()
            .create_from_path(&exe)
            .await
            .expect("create game")
    }

    async fn set_key(&self) {
        self.core
            .secrets()
            .set_sgdb_api_key(SecretInput::new("abcdef0123456789".into()))
            .await
            .expect("set key");
    }

    fn use_fake(&self, fake: FakeSgdb) -> Arc<FakeSgdb> {
        let fake = Arc::new(fake);
        self.core.assets().use_fake_sgdb(fake.clone());
        fake
    }

    async fn get(&self, id: GameId) -> GameDetail {
        self.core.games().get(id).await.expect("get")
    }

    /// The files in the game's image folder, sorted.
    fn files_of(&self, id: GameId) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(self.images.path().join(id.to_string()))
            .map(|entries| {
                entries
                    .map(|e| e.expect("entry").file_name().into_string().expect("utf-8"))
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    }

    async fn stored_path(&self, id: GameId, column: &str) -> Option<String> {
        let sql = match column {
            "icon_path" => "SELECT icon_path FROM game WHERE id = ?1",
            "hero_path" => "SELECT hero_path FROM game WHERE id = ?1",
            "icon_source" => "SELECT icon_source FROM game WHERE id = ?1",
            _ => unreachable!("unknown column {column}"),
        };
        sqlx::query_scalar(sql)
            .bind(id)
            .fetch_one(self.core.pool())
            .await
            .expect("read path")
    }
}

fn image_size(path: &str) -> (u32, u32) {
    let bytes = std::fs::read(path).expect("read image");
    decode::decode(&bytes, &[Format::Png])
        .expect("decode")
        .dimensions()
}

fn asset_events(rx: &mut Receiver<CoreEvent>) -> Vec<GameId> {
    let mut ids = Vec::new();
    while let Ok(event) = rx.try_recv() {
        if let CoreEvent::AssetsChanged(changed) = event {
            ids.push(changed.game_id);
        }
    }
    ids
}

fn sgdb_fake_with_images(game: u64) -> FakeSgdb {
    FakeSgdb {
        search: vec![sgdb_game(game, "Hades"), sgdb_game(999, "Hades II")],
        icons: vec![sgdb_asset(10, game, AssetKind::Icon, 256, 256)],
        heroes: vec![sgdb_asset(20, game, AssetKind::Hero, 1920, 620)],
        downloads: HashMap::from([
            (10, download(png(256, 256))),
            (20, download(png(1920, 620))),
        ]),
        ..FakeSgdb::default()
    }
}

// ---- exe icons and the store -------------------------------------------------------------------

#[tokio::test]
async fn icon_from_exe_stores_a_versioned_png_and_emits_an_event() {
    let f = fixture().await;
    let game = f.game_with_exe("Hades", 64).await;
    assert_eq!(game.icon_file, None);
    let mut rx = f.core.events().subscribe();
    let outcome = f
        .core
        .assets()
        .refresh(game.id, RefreshMode::IconFromExe)
        .await
        .expect("refresh");
    assert_eq!(
        outcome,
        RefreshOutcome {
            icon_updated: true,
            hero_updated: false
        }
    );
    assert_eq!(asset_events(&mut rx), vec![game.id]);

    let detail = f.get(game.id).await;
    let icon = detail.icon_file.clone().expect("icon file");
    assert!(Path::new(&icon).is_absolute());
    assert!(Path::new(&icon).starts_with(f.images.path()));
    assert_eq!(image_size(&icon), (64, 64));
    let stored = f.stored_path(game.id, "icon_path").await.expect("relative");
    assert!(
        stored.starts_with(&format!("{}/icon.", game.id)),
        "{stored}"
    );
    // The list shows the same file.
    let listed = f.core.games().list().await.expect("list");
    assert_eq!(listed[0].icon_file.as_deref(), Some(icon.as_str()));

    // A new icon replaces the old file.
    let exe = &detail.launch_configs[0].target;
    std::fs::write(
        exe,
        pe(&[PeGroup {
            id: 1,
            icons: vec![PeIcon::png(1, 32)],
        }]),
    )
    .expect("rewrite exe");
    f.core
        .assets()
        .refresh(game.id, RefreshMode::IconFromExe)
        .await
        .expect("refresh again");
    let new_icon = f.get(game.id).await.icon_file.expect("icon");
    assert_ne!(new_icon, icon);
    assert_eq!(image_size(&new_icon), (32, 32));
    assert_eq!(f.files_of(game.id).len(), 1, "{:?}", f.files_of(game.id));
}

#[tokio::test]
async fn a_native_program_has_no_icon() {
    let f = fixture().await;
    let exe = f.write("game.exe", b"\x7fELF\x02\x01\x01\0\0\0\0\0\0\0\0\0");
    let game = f.core.games().create_from_path(&exe).await.expect("create");
    let error = f
        .core
        .assets()
        .refresh(game.id, RefreshMode::IconFromExe)
        .await
        .expect_err("no icon");
    assert_eq!(error.code(), "assets.no_image");
    assert!(f.files_of(game.id).is_empty());
}

#[tokio::test]
async fn concurrent_refreshes_of_one_game_leave_one_consistent_icon() {
    let f = fixture().await;
    let game = f.game_with_exe("Hades", 48).await;
    let png_file = f.write("custom.png", &png(100, 100));
    let assets = f.core.assets();
    let mut tasks = Vec::new();
    for i in 0..8 {
        let assets = assets.clone();
        let png_file = png_file.clone();
        tasks.push(tokio::spawn(async move {
            if i % 2 == 0 {
                assets
                    .refresh(game.id, RefreshMode::IconFromExe)
                    .await
                    .map(|_| ())
            } else {
                assets
                    .set_custom_from_file(game.id, ImageKind::Icon, &png_file)
                    .await
            }
        }));
    }
    for task in tasks {
        task.await.expect("join").expect("refresh");
    }
    let files = f.files_of(game.id);
    assert_eq!(files.len(), 1, "{files:?}");
    let stored = f.stored_path(game.id, "icon_path").await.expect("path");
    assert_eq!(stored, format!("{}/{}", game.id, files[0]));
}

#[tokio::test]
async fn a_tampered_stored_path_is_never_resolved() {
    let f = fixture().await;
    let game = f.game_with_exe("Hades", 16).await;
    for value in ["../gtt.db", "/etc/passwd", "x/icon.0123abcd.png"] {
        sqlx::query("UPDATE game SET icon_path = ?2, hero_path = ?2 WHERE id = ?1")
            .bind(game.id)
            .bind(value)
            .execute(f.core.pool())
            .await
            .expect("tamper");
        let detail = f.get(game.id).await;
        assert_eq!(
            (detail.icon_file, detail.hero_file),
            (None, None),
            "{value}"
        );
        // Clearing does not touch the named file either.
        f.core
            .assets()
            .clear(game.id, ImageKind::Icon)
            .await
            .expect("clear");
    }
}

#[tokio::test]
async fn clear_removes_the_file_and_the_path() {
    let f = fixture().await;
    let game = f.game_with_exe("Hades", 16).await;
    f.core
        .assets()
        .refresh(game.id, RefreshMode::IconFromExe)
        .await
        .expect("refresh");
    let mut rx = f.core.events().subscribe();
    f.core
        .assets()
        .clear(game.id, ImageKind::Icon)
        .await
        .expect("clear");
    assert_eq!(asset_events(&mut rx), vec![game.id]);
    assert_eq!(f.get(game.id).await.icon_file, None);
    assert!(f.files_of(game.id).is_empty());
    let missing = GameId::generate();
    let error = f
        .core
        .assets()
        .clear(missing, ImageKind::Hero)
        .await
        .expect_err("missing");
    assert_eq!(error.code(), "game.not_found");
}

#[tokio::test]
async fn a_deleted_game_is_not_found_and_keeps_its_files() {
    let f = fixture().await;
    let game = f.game_with_exe("Hades", 16).await;
    f.core
        .assets()
        .refresh(game.id, RefreshMode::IconFromExe)
        .await
        .expect("refresh");
    f.core.games().delete(game.id).await.expect("delete");
    for mode in [
        RefreshMode::IconFromExe,
        RefreshMode::HeroFromIcon,
        RefreshMode::SgdbFull,
    ] {
        let error = f
            .core
            .assets()
            .refresh(game.id, mode)
            .await
            .expect_err("deleted");
        assert_eq!(error.code(), "game.not_found");
    }
    assert_eq!(f.files_of(game.id).len(), 1);
}

#[tokio::test]
async fn without_an_images_root_writes_fail_cleanly() {
    let core = Core::open_temporary().await.expect("open");
    let id = crate::db::testing::insert_game(&core, "Hades").await;
    let error = core
        .assets()
        .refresh(id, RefreshMode::IconFromExe)
        .await
        .expect_err("no exe");
    assert_eq!(error.code(), "assets.no_image");
    assert_eq!(core.games().get(id).await.expect("get").icon_file, None);
}

// ---- custom files ------------------------------------------------------------------------------

#[tokio::test]
async fn a_custom_image_is_decoded_scaled_and_stored() {
    let f = fixture().await;
    let game = f.game_with_exe("Hades", 16).await;
    let big = f.write("hero.jpg", &jpeg(4000, 1000));
    f.core
        .assets()
        .set_custom_from_file(game.id, ImageKind::Hero, &big)
        .await
        .expect("custom hero");
    let hero = f.get(game.id).await.hero_file.expect("hero");
    assert_eq!(image_size(&hero), (3840, 960));

    let icon = f.write("icon.png", &png(1024, 1024));
    f.core
        .assets()
        .set_custom_from_file(game.id, ImageKind::Icon, &icon)
        .await
        .expect("custom icon");
    let icon = f.get(game.id).await.icon_file.expect("icon");
    assert_eq!(image_size(&icon), (512, 512));
}

#[tokio::test]
async fn hostile_custom_files_change_nothing() {
    let f = fixture().await;
    let game = f.game_with_exe("Hades", 16).await;
    let mut rx = f.core.events().subscribe();
    let cases = [
        (
            f.write("bomb.png", &bomb_png(100_000, 100_000)),
            "assets.invalid_image",
        ),
        (
            f.write("cut.png", &png(64, 64)[..50]),
            "assets.invalid_image",
        ),
        (
            f.write("fake.png", b"<svg onload=alert(1)>"),
            "assets.invalid_image",
        ),
        (
            f.write("lying.ico", &ico(&[IcoEntry::png(16)], Some(40))),
            "assets.invalid_image",
        ),
        (
            f.files
                .path()
                .join("missing.png")
                .to_str()
                .expect("utf-8")
                .to_owned(),
            "validation.invalid",
        ),
        ("relative.png".to_owned(), "validation.invalid"),
    ];
    for (path, code) in cases {
        let error = f
            .core
            .assets()
            .set_custom_from_file(game.id, ImageKind::Icon, &path)
            .await
            .expect_err("refused");
        assert_eq!(error.code(), code, "{path}");
        assert!(!error.to_string().contains(&path) || path.is_empty());
    }
    assert!(f.files_of(game.id).is_empty());
    assert_eq!(f.get(game.id).await.icon_file, None);
    assert!(asset_events(&mut rx).is_empty());
}

// ---- hero from icon ----------------------------------------------------------------------------

#[tokio::test]
async fn hero_from_icon_needs_an_icon() {
    let f = fixture().await;
    let game = f.game_with_exe("Hades", 16).await;
    let mut rx = f.core.events().subscribe();
    let error = f
        .core
        .assets()
        .refresh(game.id, RefreshMode::HeroFromIcon)
        .await
        .expect_err("no icon yet");
    assert_eq!(error.code(), "assets.no_image");
    assert_eq!(f.get(game.id).await.hero_file, None);
    assert!(asset_events(&mut rx).is_empty());
}

#[tokio::test]
async fn hero_from_icon_stores_a_banner_and_replaces_it_on_the_next_refresh() {
    let f = fixture().await;
    let game = f.game_with_exe("Hades", 64).await;
    f.core
        .assets()
        .refresh(game.id, RefreshMode::IconFromExe)
        .await
        .expect("icon");
    let mut rx = f.core.events().subscribe();
    let outcome = f
        .core
        .assets()
        .refresh(game.id, RefreshMode::HeroFromIcon)
        .await
        .expect("hero");
    assert_eq!(
        outcome,
        RefreshOutcome {
            icon_updated: false,
            hero_updated: true
        }
    );
    assert_eq!(asset_events(&mut rx), vec![game.id]);

    let detail = f.get(game.id).await;
    let hero = detail.hero_file.clone().expect("hero file");
    assert_eq!(
        image_size(&hero),
        (hero::HERO_WIDTH, hero::HERO_HEIGHT),
        "the banner keeps its size when it is stored"
    );
    let stored = f.stored_path(game.id, "hero_path").await.expect("relative");
    assert!(
        stored.starts_with(&format!("{}/hero.", game.id)),
        "{stored}"
    );
    // The icon is untouched.
    assert_eq!(image_size(&detail.icon_file.expect("icon")), (64, 64));
    assert_eq!(f.files_of(game.id).len(), 2, "{:?}", f.files_of(game.id));

    // The same icon gives the same banner: the file name (the hash of the PNG) does not change,
    // and no file is left behind.
    f.core
        .assets()
        .refresh(game.id, RefreshMode::HeroFromIcon)
        .await
        .expect("again");
    assert_eq!(f.get(game.id).await.hero_file, Some(hero));
    assert_eq!(f.files_of(game.id).len(), 2, "{:?}", f.files_of(game.id));
}

// ---- SteamGridDB -------------------------------------------------------------------------------

#[tokio::test]
async fn sgdb_needs_a_key() {
    let f = fixture().await;
    let game = f.game_with_exe("Hades", 16).await;
    let fake = f.use_fake(sgdb_fake_with_images(1));
    let error = f
        .core
        .assets()
        .refresh(game.id, RefreshMode::SgdbFull)
        .await
        .expect_err("no key");
    assert_eq!(error.code(), "sgdb.no_key");
    let error = f
        .core
        .assets()
        .sgdb_search("Hades")
        .await
        .expect_err("no key");
    assert_eq!(error.code(), "sgdb.no_key");
    assert!(fake.calls().is_empty(), "SGDB was asked without a key");
}

#[tokio::test]
async fn a_search_by_name_uses_the_top_result_but_does_not_store_its_id() {
    let f = fixture().await;
    f.set_key().await;
    let game = f.game_with_exe("Hades", 16).await;
    let fake = f.use_fake(sgdb_fake_with_images(1145));
    let outcome = f
        .core
        .assets()
        .refresh(game.id, RefreshMode::SgdbFull)
        .await
        .expect("refresh");
    assert!(outcome.icon_updated && outcome.hero_updated);
    assert_eq!(
        fake.calls(),
        vec![
            "search Hades",
            "assets 1145 Icon",
            "download 10",
            "assets 1145 Hero",
            "download 20"
        ]
    );
    let detail = f.get(game.id).await;
    assert_eq!(
        detail.sgdb_id, None,
        "a name search must not set the identity"
    );
    assert_eq!(image_size(&detail.icon_file.expect("icon")), (256, 256));
    assert_eq!(image_size(&detail.hero_file.expect("hero")), (1920, 620));
}

#[tokio::test]
async fn a_picked_sgdb_id_is_used_without_a_search() {
    let f = fixture().await;
    f.set_key().await;
    let game = f.game_with_exe("Hades", 16).await;
    let fake = f.use_fake(sgdb_fake_with_images(42));
    let mut rx = f.core.events().subscribe();
    f.core
        .assets()
        .set_sgdb_id(game.id, Some(42))
        .await
        .expect("set id");
    assert!(matches!(rx.try_recv(), Ok(CoreEvent::GamesChanged(_))));
    assert_eq!(f.get(game.id).await.sgdb_id, Some(42));
    f.core
        .assets()
        .refresh(game.id, RefreshMode::SgdbFull)
        .await
        .expect("refresh");
    assert!(!fake.calls().iter().any(|c| c.starts_with("search")));
    assert!(fake.calls().contains(&"assets 42 Icon".to_owned()));
}

#[tokio::test]
async fn sgdb_ids_are_validated_and_unique() {
    let f = fixture().await;
    let a = f.game_with_exe("A", 16).await;
    let b = f.game_with_exe("B", 16).await;
    let assets = f.core.assets();
    assets.set_sgdb_id(a.id, Some(7)).await.expect("set");
    let error = assets.set_sgdb_id(b.id, Some(7)).await.expect_err("taken");
    assert_eq!(error.code(), "game.conflict");
    assert_eq!(
        crate::error::ErrorPayload::from(&error).details,
        Some(serde_json::json!({ "id": a.id.to_string() }))
    );
    for bad in [0, u64::MAX, 1 << 63] {
        let error = assets
            .set_sgdb_id(b.id, Some(bad))
            .await
            .expect_err("invalid");
        assert_eq!(error.code(), "validation.invalid", "{bad}");
    }
    // Setting the same ID again on the same game is fine; clearing frees it.
    assets.set_sgdb_id(a.id, Some(7)).await.expect("same again");
    assets.set_sgdb_id(a.id, None).await.expect("clear");
    assets.set_sgdb_id(b.id, Some(7)).await.expect("now free");
    let error = assets
        .set_sgdb_id(GameId::generate(), Some(8))
        .await
        .expect_err("missing");
    assert_eq!(error.code(), "game.not_found");
}

#[tokio::test]
async fn sgdb_errors_keep_their_codes_and_never_the_key() {
    let f = fixture().await;
    f.set_key().await;
    let game = f.game_with_exe("Hades", 16).await;
    for (error, code) in [
        (SgdbError::Unauthorized, "sgdb.unauthorized"),
        (
            SgdbError::RateLimited { retry_after: None },
            "sgdb.rate_limited",
        ),
        (SgdbError::Timeout, "sgdb.timeout"),
        (SgdbError::DisallowedHost, "sgdb.disallowed_host"),
    ] {
        f.use_fake(FakeSgdb {
            fail: Some(error),
            ..sgdb_fake_with_images(1)
        });
        let error = f
            .core
            .assets()
            .refresh(game.id, RefreshMode::SgdbFull)
            .await
            .expect_err("fails");
        assert_eq!(error.code(), code);
        let payload = crate::error::ErrorPayload::from(&error);
        assert!(!payload.message.contains("abcdef0123456789"));
        assert!(!payload.message.contains("https://"));
    }
    // No game on SGDB.
    f.use_fake(FakeSgdb::default());
    let error = f
        .core
        .assets()
        .refresh(game.id, RefreshMode::SgdbFull)
        .await
        .expect_err("nothing");
    assert_eq!(error.code(), "sgdb.not_found");
    assert!(f.files_of(game.id).is_empty());
}

#[tokio::test]
async fn a_hostile_download_is_refused_and_the_other_image_still_counts() {
    let f = fixture().await;
    f.set_key().await;
    let game = f.game_with_exe("Hades", 16).await;
    let mut fake = sgdb_fake_with_images(1);
    fake.downloads
        .insert(10, download(bomb_png(100_000, 100_000)));
    f.use_fake(fake);
    let outcome = f
        .core
        .assets()
        .refresh(game.id, RefreshMode::SgdbFull)
        .await
        .expect("hero only");
    assert_eq!(
        outcome,
        RefreshOutcome {
            icon_updated: false,
            hero_updated: true
        }
    );
    let detail = f.get(game.id).await;
    assert_eq!(detail.icon_file, None);
    assert!(detail.hero_file.is_some());

    // Both refused: the error of the first.
    let mut fake = sgdb_fake_with_images(1);
    fake.downloads.insert(10, download(b"<html>".to_vec()));
    fake.downloads
        .insert(20, download(png(10, 10)[..30].to_vec()));
    f.use_fake(fake);
    let error = f
        .core
        .assets()
        .refresh(game.id, RefreshMode::SgdbFull)
        .await
        .expect_err("both refused");
    assert_eq!(error.code(), "assets.invalid_image");
    assert!(
        f.get(game.id).await.hero_file.is_some(),
        "the old hero stays"
    );
}

#[tokio::test]
async fn search_returns_candidates_without_secrets() {
    let f = fixture().await;
    f.set_key().await;
    f.use_fake(sgdb_fake_with_images(5));
    let candidates = f.core.assets().sgdb_search("Hades").await.expect("search");
    assert_eq!(
        candidates[0],
        SgdbCandidate {
            id: 5,
            name: "Hades".into(),
            year: Some(2012),
            verified: true,
        }
    );
    assert_eq!(candidates.len(), 2);
    let json = serde_json::to_string(&candidates).expect("json");
    assert!(!json.contains("abcdef0123456789") && !json.contains("https://"));
}

#[test]
fn years_come_from_utc_release_dates() {
    assert_eq!(year_of(0), 1970);
    assert_eq!(year_of(-1), 1969);
    assert_eq!(year_of(1_704_067_199), 2023);
    assert_eq!(year_of(1_704_067_200), 2024);
    assert_eq!(year_of(i64::MAX), i32::MAX);
}

// ---- the automatic choice after adding a game --------------------------------------------------

#[tokio::test]
async fn a_new_game_prefers_sgdb_when_a_key_is_set() {
    let f = fixture().await;
    f.set_key().await;
    let game = f.game_with_exe("Hades", 16).await;
    f.use_fake(sgdb_fake_with_images(3));
    let outcome = f
        .core
        .assets()
        .populate_new_game(game.id, None)
        .await
        .expect("populate");
    assert!(outcome.icon_updated && outcome.hero_updated);
    assert_eq!(
        image_size(&f.get(game.id).await.icon_file.expect("icon")),
        (256, 256)
    );
}

#[tokio::test]
async fn a_new_game_without_a_key_takes_the_exe_icon() {
    let f = fixture().await;
    let game = f.game_with_exe("Hades", 24).await;
    let fake = f.use_fake(sgdb_fake_with_images(3));
    let outcome = f
        .core
        .assets()
        .populate_new_game(game.id, None)
        .await
        .expect("populate");
    // The icon from the program, and a hero made from it: SGDB is not asked without a key.
    assert!(outcome.icon_updated && outcome.hero_updated);
    assert!(fake.calls().is_empty());
    let detail = f.get(game.id).await;
    assert_eq!(image_size(&detail.icon_file.expect("icon")), (24, 24));
    assert_eq!(
        image_size(&detail.hero_file.expect("hero")),
        (hero::HERO_WIDTH, hero::HERO_HEIGHT)
    );
}

#[tokio::test]
async fn with_sgdb_not_preferred_the_exe_icon_and_a_generated_hero_come_first() {
    let f = fixture().await;
    f.set_key().await;
    f.core
        .settings()
        .set("assets.prefer_sgdb", serde_json::json!(false))
        .await
        .expect("setting");
    let game = f.game_with_exe("Hades", 24).await;
    let fake = f.use_fake(sgdb_fake_with_images(3));
    let outcome = f
        .core
        .assets()
        .populate_new_game(game.id, None)
        .await
        .expect("populate");
    assert!(outcome.icon_updated && outcome.hero_updated);
    // Nothing is missing after the local sources, so SGDB is not asked at all.
    assert!(fake.calls().is_empty(), "{:?}", fake.calls());
    let detail = f.get(game.id).await;
    assert_eq!(image_size(&detail.icon_file.expect("icon")), (24, 24));
    assert_eq!(
        image_size(&detail.hero_file.expect("hero")),
        (hero::HERO_WIDTH, hero::HERO_HEIGHT)
    );
}

#[tokio::test]
async fn a_failing_sgdb_falls_back_to_the_exe_icon() {
    let f = fixture().await;
    f.set_key().await;
    let game = f.game_with_exe("Hades", 24).await;
    f.use_fake(FakeSgdb {
        fail: Some(SgdbError::Network),
        ..FakeSgdb::default()
    });
    let outcome = f
        .core
        .assets()
        .populate_new_game(game.id, None)
        .await
        .expect("populate");
    // The icon, and the hero made from it: the failing SGDB takes nothing from the local sources.
    assert!(outcome.icon_updated && outcome.hero_updated);
    assert!(f.get(game.id).await.hero_file.is_some());
}

#[tokio::test]
async fn an_icon_hint_is_stored_and_used_again_on_refresh() {
    let f = fixture().await;
    let game = f.game_with_exe("Hades", 24).await;
    let icon = f.write("hint.png", &png(40, 40));
    let outcome = f
        .core
        .assets()
        .populate_new_game(
            game.id,
            Some(&IconHint::File {
                path: icon.clone(),
                index: 0,
            }),
        )
        .await
        .expect("populate with the hint");
    assert!(outcome.icon_updated);
    assert_eq!(
        image_size(&f.get(game.id).await.icon_file.expect("icon")),
        (40, 40)
    );
    let stored = f.stored_path(game.id, "icon_source").await.expect("hint");
    assert!(stored.contains("hint.png"));

    // The hint wins over the exe on a later refresh, and the exe is the fallback without it.
    f.core
        .assets()
        .refresh(game.id, RefreshMode::IconFromExe)
        .await
        .expect("refresh");
    assert_eq!(
        image_size(&f.get(game.id).await.icon_file.expect("icon")),
        (40, 40)
    );
    std::fs::remove_file(&icon).expect("remove hint file");
    f.core
        .assets()
        .refresh(game.id, RefreshMode::IconFromExe)
        .await
        .expect("fallback");
    assert_eq!(
        image_size(&f.get(game.id).await.icon_file.expect("icon")),
        (24, 24)
    );

    // A hint that fails the checks is dropped, and the stored one stays.
    f.core
        .assets()
        .populate_new_game(
            game.id,
            Some(&IconHint::File {
                path: "relative.ico".into(),
                index: 0,
            }),
        )
        .await
        .expect("a bad hint is not an error");
    let stored = f.stored_path(game.id, "icon_source").await.expect("hint");
    assert!(stored.contains("hint.png"));
}

#[tokio::test]
async fn a_game_without_a_program_or_hint_still_gets_sgdb_images_with_a_key() {
    for prefer_sgdb in [true, false] {
        let f = fixture().await;
        f.set_key().await;
        f.core
            .settings()
            .set("assets.prefer_sgdb", serde_json::json!(prefer_sgdb))
            .await
            .expect("setting");
        // Like a game added from a `steam://` shortcut: no executable, no icon hint.
        let id = crate::db::testing::insert_game(&f.core, "Hades").await;
        f.use_fake(sgdb_fake_with_images(3));
        let outcome = f
            .core
            .assets()
            .populate_new_game(id, None)
            .await
            .expect("populate");
        assert!(
            outcome.icon_updated && outcome.hero_updated,
            "{prefer_sgdb}"
        );
    }
}

/// Waits for `assets-changed` for `game_id`, for the background population.
async fn wait_for_assets(rx: &mut Receiver<CoreEvent>, game_id: GameId) {
    let wait = async {
        loop {
            if let Ok(CoreEvent::AssetsChanged(changed)) = rx.recv().await
                && changed.game_id == game_id
            {
                return;
            }
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(20), wait)
        .await
        .expect("assets-changed in time");
}

#[cfg(unix)]
#[tokio::test]
async fn a_game_added_from_a_shortcut_gets_the_hint_icon_in_the_background() {
    use std::os::unix::fs::PermissionsExt;

    let f = fixture().await;
    let program = f.write("game.x86_64", b"\x7fELF\x02\x01\x01\0\0\0\0\0\0\0\0\0");
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let icon = f.write("game-icon.png", &png(36, 36));
    let shortcut = f.write(
        "game.desktop",
        format!("[Desktop Entry]\nType=Application\nName=Hades\nIcon={icon}\nExec={program}\n")
            .as_bytes(),
    );
    let mut rx = f.core.events().subscribe();
    let game = f
        .core
        .games()
        .create_from_picked(&shortcut)
        .await
        .expect("add from shortcut");
    wait_for_assets(&mut rx, game.id).await;
    assert_eq!(
        image_size(&f.get(game.id).await.icon_file.expect("icon")),
        (36, 36)
    );
    let stored = f.stored_path(game.id, "icon_source").await.expect("hint");
    assert!(stored.contains("game-icon.png"));
}

#[tokio::test]
async fn a_game_added_from_its_program_gets_the_exe_icon_in_the_background() {
    let f = fixture().await;
    let exe = f.write(
        "Hades.exe",
        &pe(&[PeGroup {
            id: 1,
            icons: vec![PeIcon::png(1, 20)],
        }]),
    );
    let mut rx = f.core.events().subscribe();
    let game = f.core.games().create_from_picked(&exe).await.expect("add");
    wait_for_assets(&mut rx, game.id).await;
    assert_eq!(
        image_size(&f.get(game.id).await.icon_file.expect("icon")),
        (20, 20)
    );
}

#[tokio::test]
async fn the_database_refuses_an_icon_source_that_is_not_json() {
    let f = fixture().await;
    let game = f.game_with_exe("Hades", 24).await;
    let result = sqlx::query("UPDATE game SET icon_source = 'not json' WHERE id = ?1")
        .bind(game.id)
        .execute(f.core.pool())
        .await;
    assert!(result.is_err());
}

#[tokio::test]
async fn the_images_root_defaults_to_a_folder_next_to_the_database() {
    let config = crate::CoreConfig::new(PathBuf::from("/data/gtt.db"));
    assert_eq!(
        config.effective_images_root(),
        PathBuf::from("/data/images")
    );
    let config = config.with_images_root("/elsewhere/images");
    assert_eq!(
        config.effective_images_root(),
        PathBuf::from("/elsewhere/images")
    );
}

/// The page can set the default config's target to any path over IPC. Reading that file for an
/// icon would put its pixels where the page can read them, so a target that is not confirmed is
/// not read (ADR 0014, ADR 0020).
#[tokio::test]
async fn a_target_set_by_the_page_is_not_read_for_an_icon() {
    let f = fixture().await;
    let game = f.game_with_exe("Game", 32).await;
    f.core
        .assets()
        .refresh(game.id, RefreshMode::IconFromExe)
        .await
        .expect("the picked program gives an icon");
    let before = f.stored_path(game.id, "icon_path").await;
    assert!(before.is_some());

    // A private image elsewhere on disk that the user never picked. On Windows a target must end
    // in `.exe`, so the page names it that way; the reader goes by the content, not the name.
    let name = if cfg!(windows) {
        "holiday-photo.exe"
    } else {
        "holiday-photo.png"
    };
    let private = f.write(name, &png(300, 200));
    let config_id = game.launch_configs[0].id;
    f.core
        .games()
        .launch_configs()
        .update(
            config_id,
            crate::games::LaunchConfigPatch {
                target: Some(private.clone()),
                ..Default::default()
            },
        )
        .await
        .expect("the page retargets the config");
    let error = f
        .core
        .assets()
        .refresh(game.id, RefreshMode::IconFromExe)
        .await
        .unwrap_err();
    assert_eq!(error.code(), "assets.no_image");
    assert!(error.to_string().contains("not confirmed"), "{error}");
    assert_eq!(f.stored_path(game.id, "icon_path").await, before);

    // Once the user approves the new target in the launcher's dialog, it is the game's program.
    let stored = crate::games::load_for_launch(f.core.pool(), game.id, None)
        .await
        .expect("load config");
    assert!(
        crate::games::store_confirmation(f.core.pool(), &stored)
            .await
            .expect("confirm")
    );
    f.core
        .assets()
        .refresh(game.id, RefreshMode::IconFromExe)
        .await
        .expect("a confirmed target is read");
    let after = f.stored_path(game.id, "icon_path").await.expect("icon");
    let stored = f.images.path().join(after);
    assert_eq!(image_size(stored.to_str().unwrap()), (300, 200));
}

/// The icon hint of a picked shortcut is still used when the config is not confirmed: no IPC
/// command can set it, and the user picked the shortcut that named it.
#[cfg(unix)]
#[tokio::test]
async fn the_icon_hint_of_a_picked_shortcut_still_works_unconfirmed() {
    let f = fixture().await;
    let icon = f.write("icon.png", &png(64, 64));
    let program = f.write("game", b"");
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    }
    let shortcut = f.write(
        "Game.desktop",
        format!("[Desktop Entry]\nType=Application\nName=Game\nIcon={icon}\nExec={program} --x\n")
            .as_bytes(),
    );
    let (game, hint) = f
        .core
        .games()
        .create_from_shortcut(&shortcut, crate::shortcuts::ShortcutFormat::Desktop)
        .await
        .expect("create from shortcut");
    let outcome = f
        .core
        .assets()
        .populate_new_game(game.id, hint.as_ref())
        .await
        .expect("populate");
    assert!(outcome.icon_updated);
    let path = f.stored_path(game.id, "icon_path").await.expect("icon");
    let stored = f.images.path().join(path);
    assert_eq!(image_size(stored.to_str().unwrap()), (64, 64));
}
