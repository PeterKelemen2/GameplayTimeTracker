//! The secrets service over an in-memory credential store, and on Unix over a real fallback file
//! in a temporary folder. No test touches the OS credential store.

use super::credential::MemoryMode;
use super::*;

const KEY: &str = "0123456789abcdef0123456789abcdef";
const OTHER: &str = "FEDCBA9876543210fedcba9876543210";

fn service(mode: MemoryMode, file: Option<PathBuf>) -> (Secrets, Arc<MemoryStore>) {
    let store = Arc::new(MemoryStore::with_mode(mode));
    let secrets = Secrets::with_store(Arc::clone(&store) as Arc<dyn CredentialStore>, file);
    (secrets, store)
}

fn input(text: &str) -> SecretInput {
    SecretInput::new(text.to_owned())
}

fn stored(storage: Storage) -> SecretStatus {
    SecretStatus::stored(storage)
}

#[tokio::test]
async fn set_get_status_and_clear_in_the_credential_store() {
    let (secrets, _) = service(MemoryMode::Available, None);
    assert_eq!(
        secrets.sgdb_key_status().await.ok(),
        Some(SecretStatus::NOT_SET)
    );
    assert!(secrets.sgdb_api_key().await.expect("get").is_none());

    let status = secrets
        .set_sgdb_api_key(input(&format!("  {KEY}\n")))
        .await
        .expect("set");
    assert_eq!(status, stored(Storage::Keyring));
    assert_eq!(
        secrets.sgdb_key_status().await.ok(),
        Some(stored(Storage::Keyring))
    );
    let key = secrets.sgdb_api_key().await.expect("get").expect("stored");
    assert_eq!(key.expose(), KEY, "trimmed");

    secrets
        .set_sgdb_api_key(input(OTHER))
        .await
        .expect("replace");
    let key = secrets.sgdb_api_key().await.expect("get").expect("stored");
    assert_eq!(key.expose(), OTHER);

    secrets.clear_sgdb_api_key().await.expect("clear");
    secrets.clear_sgdb_api_key().await.expect("clear twice");
    assert_eq!(
        secrets.sgdb_key_status().await.ok(),
        Some(SecretStatus::NOT_SET)
    );
}

#[tokio::test]
async fn the_in_memory_core_has_its_own_store() {
    let core = crate::Core::open_in_memory().await.expect("open");
    let secrets = core.secrets();
    secrets.set_sgdb_api_key(input(KEY)).await.expect("set");
    assert_eq!(
        core.clone().secrets().sgdb_key_status().await.ok(),
        Some(stored(Storage::Keyring))
    );
    core.shutdown().await;
}

#[tokio::test]
async fn invalid_keys_are_refused_and_never_quoted() {
    let (secrets, store) = service(MemoryMode::Available, None);
    let long = "a".repeat(SGDB_KEY_MAX_LEN + 1);
    let huge = "b".repeat(10 * 1024 * 1024);
    let hostile = [
        "",
        "   ",
        "\t\n",
        "abc def",
        "abc\0def",
        "abc\ndef",
        "abc\u{1b}[31mdef",
        "abc-def",
        "abc_def",
        "abc.def",
        "key\"},\"x\":\"y",
        "../../etc/passwd",
        "ключ1234",
        "abcdé",
        "\u{ff10}\u{ff11}", // full-width digits
        "abc\u{200b}def",   // zero-width space inside
        long.as_str(),
        huge.as_str(),
    ];
    for text in hostile {
        let error = secrets
            .set_sgdb_api_key(input(text))
            .await
            .expect_err("refused");
        assert_eq!(error.code(), "validation.invalid", "{text:?}");
        let payload = crate::error::ErrorPayload::from(&error);
        assert_eq!(payload.details, Some(serde_json::json!({ "field": "key" })));
        let visible = format!("{} {error:?}", payload.message);
        let probe = text.trim();
        if probe.len() > 2 {
            assert!(!visible.contains(probe), "{visible}");
        }
    }
    assert!(store.get(SecretName::SgdbApiKey).expect("get").is_none());

    // The longest key that is allowed, and lowercase, uppercase and digits.
    let longest = "Z9".repeat(SGDB_KEY_MAX_LEN / 2);
    secrets
        .set_sgdb_api_key(input(&longest))
        .await
        .expect("max length");
}

#[test]
fn keys_never_print() {
    let key = SecretKey::sgdb(KEY).expect("valid");
    let text = format!("{key:?} {:?}", Some(&key));
    assert!(!text.contains("0123"), "{text}");
    assert!(text.contains("redacted"));
    let text = format!("{:?}", input(KEY));
    assert!(!text.contains("0123"), "{text}");
}

#[test]
fn secret_input_is_a_plain_string_on_the_wire() {
    let parsed: SecretInput = serde_json::from_str(&format!("\"{KEY}\"")).expect("parse");
    assert_eq!(parsed.0, KEY);
}

#[test]
fn status_serializes_without_the_key() {
    let json = serde_json::to_value(stored(Storage::File)).expect("json");
    assert_eq!(json, serde_json::json!({ "set": true, "storage": "file" }));
    let json = serde_json::to_value(stored(Storage::Keyring)).expect("json");
    assert_eq!(
        json,
        serde_json::json!({ "set": true, "storage": "keyring" })
    );
    let json = serde_json::to_value(SecretStatus::NOT_SET).expect("json");
    assert_eq!(json, serde_json::json!({ "set": false, "storage": null }));
}

#[tokio::test]
async fn a_failing_store_is_an_error_not_a_reason_for_the_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("secrets.json");
    let (secrets, _) = service(MemoryMode::Failing, Some(path.clone()));
    let error = secrets
        .set_sgdb_api_key(input(KEY))
        .await
        .expect_err("locked");
    assert_eq!(error.code(), "secrets.store_failed");
    assert!(!format!("{error} {error:?}").contains(KEY));
    assert!(
        !path.exists(),
        "no file when the store answers with an error"
    );
    let error = secrets.sgdb_key_status().await.expect_err("locked");
    assert_eq!(error.code(), "secrets.store_failed");
    let error = secrets.clear_sgdb_api_key().await.expect_err("locked");
    assert_eq!(error.code(), "secrets.store_failed");
}

#[tokio::test]
async fn without_a_store_or_a_file_saving_is_an_error() {
    // Windows, or a core without a fallback path: never a plaintext file.
    let (secrets, _) = service(MemoryMode::Unavailable, None);
    let error = secrets
        .set_sgdb_api_key(input(KEY))
        .await
        .expect_err("no store");
    assert_eq!(error.code(), "secrets.unavailable");
    let error = secrets.sgdb_api_key().await.expect_err("no store");
    assert_eq!(error.code(), "secrets.unavailable");
    secrets
        .clear_sgdb_api_key()
        .await
        .expect("nothing to clear");
}

#[tokio::test]
async fn a_bad_value_in_the_store_is_an_error_without_the_value() {
    let (secrets, store) = service(MemoryMode::Available, None);
    store
        .set(SecretName::SgdbApiKey, "not a key \u{1b}")
        .expect("set");
    let error = secrets.sgdb_api_key().await.expect_err("bad value");
    assert_eq!(error.code(), "secrets.store_failed");
    assert!(!format!("{error:?}").contains("not a key"));
}

#[cfg(unix)]
mod fallback_file {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    use super::*;

    #[tokio::test]
    async fn without_a_store_the_key_goes_to_a_0600_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("secrets.json");
        let (secrets, _) = service(MemoryMode::Unavailable, Some(path.clone()));
        assert_eq!(
            secrets.sgdb_key_status().await.ok(),
            Some(SecretStatus::NOT_SET)
        );

        let status = secrets.set_sgdb_api_key(input(KEY)).await.expect("set");
        assert_eq!(status, stored(Storage::File));
        assert_eq!(
            std::fs::metadata(&path).expect("stat").mode() & 0o777,
            0o600
        );
        assert_eq!(
            secrets.sgdb_key_status().await.ok(),
            Some(stored(Storage::File))
        );
        let key = secrets.sgdb_api_key().await.expect("get").expect("stored");
        assert_eq!(key.expose(), KEY);

        secrets.clear_sgdb_api_key().await.expect("clear");
        assert!(!path.exists());
        assert_eq!(
            secrets.sgdb_key_status().await.ok(),
            Some(SecretStatus::NOT_SET)
        );
    }

    #[tokio::test]
    async fn a_key_in_the_file_is_read_from_the_file_even_when_a_store_answers() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("secrets.json");
        let (secrets, store) = service(MemoryMode::Unavailable, Some(path.clone()));
        secrets
            .set_sgdb_api_key(input(KEY))
            .await
            .expect("set in file");

        // A Secret Service starts later and holds an older key: the file still wins.
        store.set_mode(MemoryMode::Available);
        store.set(SecretName::SgdbApiKey, OTHER).expect("older key");
        let key = secrets.sgdb_api_key().await.expect("get").expect("stored");
        assert_eq!(key.expose(), KEY);
        assert_eq!(
            secrets.sgdb_key_status().await.ok(),
            Some(stored(Storage::File))
        );

        // Saving again moves the key into the store and out of the file.
        secrets.set_sgdb_api_key(input(OTHER)).await.expect("set");
        assert!(!path.exists());
        assert_eq!(
            secrets.sgdb_key_status().await.ok(),
            Some(stored(Storage::Keyring))
        );

        // Removing deletes it everywhere.
        secrets.clear_sgdb_api_key().await.expect("clear");
        assert!(store.get(SecretName::SgdbApiKey).expect("get").is_none());
    }

    #[tokio::test]
    async fn removing_deletes_from_the_file_and_the_store() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("secrets.json");
        let (secrets, store) = service(MemoryMode::Unavailable, Some(path.clone()));
        secrets
            .set_sgdb_api_key(input(KEY))
            .await
            .expect("set in file");
        store.set_mode(MemoryMode::Available);
        store.set(SecretName::SgdbApiKey, OTHER).expect("older key");
        secrets.clear_sgdb_api_key().await.expect("clear");
        assert!(!path.exists());
        assert!(store.get(SecretName::SgdbApiKey).expect("get").is_none());
    }

    #[tokio::test]
    async fn a_wide_file_is_refused_until_the_key_is_saved_or_removed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("secrets.json");
        let (secrets, store) = service(MemoryMode::Unavailable, Some(path.clone()));
        secrets.set_sgdb_api_key(input(KEY)).await.expect("set");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644))
            .expect("chmod (test setup)");

        // Even with a store that answers: the file may hold the key, so it is not skipped.
        store.set_mode(MemoryMode::Available);
        for error in [
            secrets.sgdb_key_status().await.expect_err("refused"),
            secrets
                .sgdb_api_key()
                .await
                .map(|_| SecretStatus::NOT_SET)
                .expect_err("refused"),
        ] {
            assert_eq!(error.code(), "secrets.file_rejected");
            let payload = crate::error::ErrorPayload::from(&error);
            assert!(!payload.message.contains(KEY));
            assert!(
                !payload.message.contains('/'),
                "no path: {}",
                payload.message
            );
        }
        assert_eq!(
            std::fs::metadata(&path).expect("stat").mode() & 0o777,
            0o644
        );

        secrets.clear_sgdb_api_key().await.expect("remove");
        assert!(!path.exists());
        assert_eq!(
            secrets.sgdb_key_status().await.ok(),
            Some(SecretStatus::NOT_SET)
        );
    }

    #[tokio::test]
    async fn errors_and_debug_output_never_hold_the_key() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("secrets.json");
        let (secrets, _) = service(MemoryMode::Unavailable, Some(path.clone()));
        secrets.set_sgdb_api_key(input(KEY)).await.expect("set");
        let debug = format!("{secrets:?}");
        assert!(!debug.contains(KEY), "{debug}");
        // A damaged file that still contains the key.
        std::fs::remove_file(&path).expect("remove");
        let mut file = super::super::file::create_private(&path).expect("create");
        std::io::Write::write_all(&mut file, format!("{{\"version\":1,{KEY}").as_bytes())
            .expect("write");
        drop(file);
        let error = secrets.sgdb_api_key().await.expect_err("damaged");
        let payload = crate::error::ErrorPayload::from(&error);
        let text = format!("{error} {error:?} {payload:?}");
        assert!(!text.contains(KEY), "{text}");
    }
}
