use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{HeaderMap, Method, Request, StatusCode, header},
};
use tower::ServiceExt;

use sqlx::PgPool;

use crate::{
    Asset, AssetSource, Embedded, app,
    testing::{db_test, state_with_db, state_without_db},
};

const INDEX_HTML: &str = r#"<!doctype html><div id="app"></div>"#;
const SECRET: &str = "SECRET-FROM-OUTSIDE-THE-WEB-ROOT";

/// An in-memory web root. It records every key the handler asks for.
#[derive(Clone, Default)]
struct MemoryAssets {
    files: Arc<HashMap<String, Asset>>,
    asked: Arc<Mutex<Vec<String>>>,
}

impl MemoryAssets {
    fn new(files: &[(&str, &str, &str)]) -> Self {
        let files = files
            .iter()
            .map(|&(path, mime, body)| {
                let asset = Asset {
                    data: body.as_bytes().to_vec().into(),
                    mime: mime.to_owned(),
                };
                (path.to_owned(), asset)
            })
            .collect();
        Self {
            files: Arc::new(files),
            asked: Arc::default(),
        }
    }

    /// A built web app, plus files at paths that only a traversal could reach.
    fn built() -> Self {
        Self::new(&[
            ("index.html", "text/html", INDEX_HTML),
            ("assets/app.js", "text/javascript", "console.log(1)"),
            ("assets/my file.css", "text/css", "a{}"),
            ("favicon.ico", "image/x-icon", "icon"),
            ("../Cargo.toml", "text/plain", SECRET),
            ("assets/../../Cargo.toml", "text/plain", SECRET),
            ("assets/../Cargo.toml", "text/plain", SECRET),
            ("../../Cargo.toml", "text/plain", SECRET),
            ("Cargo.toml", "text/plain", SECRET),
            ("/Cargo.toml", "text/plain", SECRET),
        ])
    }

    fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }
}

impl AssetSource for MemoryAssets {
    fn get(&self, path: &str) -> Option<Asset> {
        self.asked.lock().unwrap().push(path.to_owned());
        self.files.get(path).cloned()
    }
}

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    body: String,
}

impl Reply {
    fn header(&self, name: header::HeaderName) -> &str {
        self.headers
            .get(&name)
            .unwrap_or_else(|| panic!("no {name} header"))
            .to_str()
            .unwrap()
    }
}

async fn send(router: &Router, method: Method, uri: &str) -> Reply {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .body(Body::empty())
        .unwrap();
    let response = router.clone().oneshot(request).await.unwrap();
    let (parts, body) = response.into_parts();
    let body = to_bytes(body, usize::MAX).await.unwrap();
    Reply {
        status: parts.status,
        headers: parts.headers,
        body: String::from_utf8_lossy(&body).into_owned(),
    }
}

async fn get(router: &Router, uri: &str) -> Reply {
    send(router, Method::GET, uri).await
}

fn built_app() -> Router {
    app(state_without_db(MemoryAssets::built()))
}

db_test! {
    async fn healthz_answers_ok_when_the_database_answers(pool: PgPool) {
        let router = app(state_with_db(pool, MemoryAssets::built()));
        let reply = get(&router, "/healthz").await;
        assert_eq!(reply.status, StatusCode::OK);
        assert!(reply.header(header::CONTENT_TYPE).starts_with("text/plain"));
        assert_eq!(reply.header(header::CACHE_CONTROL), "no-store");
        assert_eq!(reply.body, "ok");
    }
}

db_test! {
    async fn healthz_works_without_a_built_web_app(pool: PgPool) {
        let reply = get(&app(state_with_db(pool, MemoryAssets::default())), "/healthz").await;
        assert_eq!(reply.status, StatusCode::OK);
        assert_eq!(reply.body, "ok");
    }
}

/// The pool of [`state_without_db`] cannot connect. `/healthz` gives up after 2 s.
#[tokio::test]
async fn healthz_answers_503_when_the_database_does_not_answer() {
    let reply = get(&built_app(), "/healthz").await;
    assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(reply.header(header::CONTENT_TYPE).starts_with("text/plain"));
    assert_eq!(reply.header(header::CACHE_CONTROL), "no-store");
    assert_eq!(reply.body, "database unavailable");
}

#[tokio::test]
async fn root_serves_index_html_that_must_be_revalidated() {
    let reply = get(&built_app(), "/").await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.header(header::CONTENT_TYPE), "text/html");
    assert_eq!(reply.header(header::CACHE_CONTROL), "no-cache");
    assert_eq!(reply.body, INDEX_HTML);
}

#[tokio::test]
async fn index_html_by_name_is_not_cached_either() {
    let reply = get(&built_app(), "/index.html").await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.header(header::CACHE_CONTROL), "no-cache");
    assert_eq!(reply.body, INDEX_HTML);
}

#[tokio::test]
async fn unknown_paths_fall_back_to_index_html() {
    let router = built_app();
    for uri in [
        "/games/123",
        "/games/123/",
        "/some//deep/route",
        "/apix",
        "/assets",
    ] {
        let reply = get(&router, uri).await;
        assert_eq!(reply.status, StatusCode::OK, "{uri}");
        assert_eq!(reply.header(header::CACHE_CONTROL), "no-cache", "{uri}");
        assert_eq!(reply.body, INDEX_HTML, "{uri}");
    }
}

#[tokio::test]
async fn query_strings_do_not_change_the_file() {
    let reply = get(&built_app(), "/assets/app.js?v=1").await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.body, "console.log(1)");
}

#[tokio::test]
async fn hashed_assets_are_immutable_and_keep_their_content_type() {
    let reply = get(&built_app(), "/assets/app.js").await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.header(header::CONTENT_TYPE), "text/javascript");
    assert_eq!(
        reply.header(header::CACHE_CONTROL),
        "public, max-age=31536000, immutable"
    );
    assert_eq!(reply.body, "console.log(1)");
}

#[tokio::test]
async fn percent_encoded_file_names_are_decoded_once() {
    let router = built_app();
    let reply = get(&router, "/assets/my%20file.css").await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.header(header::CONTENT_TYPE), "text/css");

    // `%61` is `a`, so this is still under /assets/.
    let reply = get(&router, "/%61ssets/missing.js").await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn other_files_are_served_but_revalidated() {
    let reply = get(&built_app(), "/favicon.ico").await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.header(header::CONTENT_TYPE), "image/x-icon");
    assert_eq!(reply.header(header::CACHE_CONTROL), "no-cache");
}

#[tokio::test]
async fn a_missing_asset_is_a_404_and_never_html() {
    let router = built_app();
    for uri in ["/assets/x.js", "/assets/", "/assets/deep/x.css"] {
        let reply = get(&router, uri).await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND, "{uri}");
        assert!(!reply.body.contains("<div"), "{uri}");
        assert_ne!(reply.header(header::CONTENT_TYPE), "text/html", "{uri}");
    }
}

#[tokio::test]
async fn an_unknown_api_path_is_a_404_in_the_stable_error_shape() {
    let router = built_app();
    for (method, uri) in [
        (Method::GET, "/api/v1/nope"),
        (Method::POST, "/api/v1/nope"),
        (Method::GET, "/api"),
        (Method::GET, "/api/"),
        (Method::DELETE, "/api/whatever/else"),
        (Method::GET, "/%61pi/v1/nope"),
    ] {
        let reply = send(&router, method.clone(), uri).await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND, "{method} {uri}");
        assert_eq!(
            reply.header(header::CONTENT_TYPE),
            "application/json",
            "{method} {uri}"
        );
        let json: serde_json::Value = serde_json::from_str(&reply.body).unwrap();
        assert_eq!(json["code"], "not_found", "{method} {uri}");
        assert!(json["message"].as_str().is_some_and(|m| !m.is_empty()));
        assert!(json.get("details").is_none(), "{method} {uri}");
    }
}

#[tokio::test]
async fn methods_other_than_get_and_head_get_405() {
    let router = built_app();
    for (method, uri) in [
        (Method::POST, "/"),
        (Method::PUT, "/games/123"),
        (Method::DELETE, "/assets/app.js"),
        (Method::POST, "/healthz"),
    ] {
        let reply = send(&router, method.clone(), uri).await;
        assert_eq!(
            reply.status,
            StatusCode::METHOD_NOT_ALLOWED,
            "{method} {uri}"
        );
    }
}

#[tokio::test]
async fn head_returns_the_headers_without_a_body() {
    let reply = send(&built_app(), Method::HEAD, "/").await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.header(header::CONTENT_TYPE), "text/html");
    assert_eq!(reply.header(header::CACHE_CONTROL), "no-cache");
    assert_eq!(
        reply.header(header::CONTENT_LENGTH),
        INDEX_HTML.len().to_string()
    );
    assert!(reply.body.is_empty());
}

/// Request targets that try to leave the web root, in every encoding we could think of.
const TRAVERSAL_URIS: &[&str] = &[
    "/../../Cargo.toml",
    "/../Cargo.toml",
    "/%2e%2e/%2e%2e/Cargo.toml",
    "/%2E%2E/%2E%2E/Cargo.toml",
    "/assets/..%2f..%2fCargo.toml",
    "/assets/..%2F..%2FCargo.toml",
    "/assets/%2e%2e/%2e%2e/Cargo.toml",
    "/assets/../../Cargo.toml",
    "/..%2f..%2fCargo.toml",
    "/..%5c..%5cCargo.toml",
    "/..\\..\\Cargo.toml",
    "/assets/..\\..\\Cargo.toml",
    "/%252e%252e/%252e%252e/Cargo.toml",
    "/./Cargo.toml",
    "/assets/./../Cargo.toml",
    "/%2fetc%2fpasswd",
    "/C:/Windows/win.ini",
    "/%00/Cargo.toml",
];

#[tokio::test]
async fn path_traversal_never_reaches_another_file() {
    let assets = MemoryAssets::built();
    let router = app(state_without_db(assets.clone()));

    for uri in TRAVERSAL_URIS {
        let reply = get(&router, uri).await;
        assert!(
            reply.status == StatusCode::OK || reply.status == StatusCode::NOT_FOUND,
            "{uri}: {}",
            reply.status
        );
        assert!(!reply.body.contains(SECRET), "{uri} leaked a file");
        assert!(
            reply.body == INDEX_HTML || reply.status == StatusCode::NOT_FOUND,
            "{uri} returned something other than index.html or a 404"
        );
    }

    // The source is never asked for a key that could leave the web root.
    for key in assets.asked() {
        let escapes = key.split('/').any(|part| part == ".." || part == ".")
            || key.starts_with('/')
            || key.contains(['\\', ':', '\0']);
        assert!(!escapes, "the source was asked for {key:?}");
    }
}

#[tokio::test]
async fn traversal_under_assets_is_a_404_not_html() {
    let router = built_app();
    for uri in [
        "/assets/..%2f..%2fCargo.toml",
        "/assets/../../Cargo.toml",
        "/assets/..\\..\\Cargo.toml",
    ] {
        let reply = get(&router, uri).await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND, "{uri}");
    }
}

/// The same attempts against the real embedded source. A debug build reads the disk here, so this is the check that
/// rust-embed cannot be talked into serving the repository's own files. It passes with or without a built web app.
#[tokio::test]
async fn path_traversal_never_reaches_a_file_outside_the_embedded_folder() {
    let router = app(state_without_db(Embedded));
    for uri in TRAVERSAL_URIS {
        let reply = get(&router, uri).await;
        for marker in ["[workspace]", "[package]", "cloud-server", "root:x:"] {
            assert!(
                !reply.body.contains(marker),
                "{uri} returned a file outside dist"
            );
        }
    }
}

#[tokio::test]
async fn without_index_html_the_ui_answers_503_with_a_plain_message() {
    let assets = MemoryAssets::new(&[("assets/app.js", "text/javascript", "console.log(1)")]);
    let router = app(state_without_db(assets));

    for uri in ["/", "/games/123", "/index.html"] {
        let reply = get(&router, uri).await;
        assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE, "{uri}");
        assert!(reply.header(header::CONTENT_TYPE).starts_with("text/plain"));
        assert!(reply.body.contains("web UI not built"), "{uri}");
    }

    // Files that exist are still served, a missing asset is still a 404, and the API is unaffected.
    assert_eq!(get(&router, "/assets/app.js").await.status, StatusCode::OK);
    assert_eq!(
        get(&router, "/assets/x.js").await.status,
        StatusCode::NOT_FOUND
    );
    let api = get(&router, "/api/v1/nope").await;
    assert_eq!(api.status, StatusCode::NOT_FOUND);
    assert!(api.body.contains("not_found"));
}

mod hardening;
