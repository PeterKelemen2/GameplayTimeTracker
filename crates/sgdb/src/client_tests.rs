//! Tests of [`SgdbClient`] against the local mock server.

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use crate::test_server::{MockServer, Reply};
use crate::{
    ApiKey, Asset, AssetKind, ImageFormat, Limits, SgdbClient, SgdbError, SgdbSource, best_hero,
    best_icon,
};

const KEY: &str = "0123456789abcdef0123456789abcdef";
const MIB: u64 = 1024 * 1024;

fn test_limits() -> Limits {
    Limits {
        connect_timeout: Duration::from_secs(2),
        api_timeout: Duration::from_secs(5),
        download_timeout: Duration::from_secs(10),
        ..Limits::default()
    }
}

fn client_with(server: &MockServer, limits: Limits) -> SgdbClient {
    SgdbClient::for_tests(
        &ApiKey::new(KEY).unwrap(),
        &server.ip_url("/api/v2/"),
        &["localhost"],
        limits,
    )
    .unwrap()
}

fn client(server: &MockServer) -> SgdbClient {
    client_with(server, test_limits())
}

fn production_client() -> SgdbClient {
    SgdbClient::new(&ApiKey::new(KEY).unwrap(), Limits::default()).unwrap()
}

fn asset(kind: AssetKind, url: String) -> Asset {
    Asset {
        id: 1,
        game_id: 2,
        kind,
        width: 256,
        height: 256,
        format: ImageFormat::Png,
        score: 0,
        url,
    }
}

/// The checks every error must pass: no key, no URL in the text shown to the user.
fn assert_safe(error: &SgdbError) {
    let text = error.to_string();
    assert!(!text.contains(KEY), "{text}");
    assert!(!text.contains("http"), "{text}");
    assert!(!text.contains("127.0.0.1"), "{text}");
}

// --- API calls ---

#[tokio::test]
async fn search_sends_the_key_only_in_the_header_and_parses_results() {
    let server = MockServer::start(|_| {
        Reply::json(
            200,
            r#"{"success":true,"data":[
                {"id":5,"name":"Half-Life 2","types":["steam"],"verified":true,"release_date":1100000000},
                {"id":6,"name":"Half-Life 2: \u001b[31mEpisode One\u0000","verified":false,"extra":{"x":1}},
                {"id":7},
                {"id":"8","name":"wrong type"},
                {"id":0,"name":"zero"},
                "not an object"
            ]}"#,
        )
    })
    .await;
    let games = client(&server).search("  Half-Life 2 ").await.unwrap();

    let names: Vec<_> = games.iter().map(|g| (g.id, g.name.as_str())).collect();
    assert_eq!(
        names,
        [(5, "Half-Life 2"), (6, "Half-Life 2: [31mEpisode One")]
    );
    assert!(games[0].verified);
    assert_eq!(games[0].release_date, Some(1_100_000_000));

    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].target,
        "/api/v2/search/autocomplete/Half-Life%202"
    );
    assert_eq!(
        requests[0].header("authorization"),
        Some(format!("Bearer {KEY}").as_str())
    );
    assert!(!requests[0].target.contains(KEY));
}

#[tokio::test]
async fn search_term_is_one_encoded_path_segment() {
    let server = MockServer::start(|_| Reply::json(200, r#"{"success":true,"data":[]}"#)).await;
    let games = client(&server).search("a/b?c#d%e\\f").await.unwrap();
    assert!(games.is_empty());
    let target = &server.requests()[0].target;
    assert!(
        target.starts_with("/api/v2/search/autocomplete/a%2Fb%3Fc%23d%25e"),
        "{target}"
    );
    assert!(!target.contains('?'), "{target}");
    assert!(!target.contains('#'), "{target}");
}

#[tokio::test]
async fn bad_search_terms_send_no_request() {
    let server = MockServer::start(|_| Reply::status(500)).await;
    let client = client(&server);
    for term in ["", " ", ".", "..", "tab\there", &"x".repeat(101)] {
        let error = client.search(term).await.unwrap_err();
        assert_eq!(error.code(), "sgdb.invalid_input", "{term:?}");
    }
    assert_eq!(
        client.game(0).await.unwrap_err().code(),
        "sgdb.invalid_input"
    );
    assert_eq!(
        client.assets(0, AssetKind::Icon).await.unwrap_err().code(),
        "sgdb.invalid_input"
    );
    assert!(server.requests().is_empty());
}

#[tokio::test]
async fn game_by_id() {
    let server = MockServer::start(|target| match target {
        "/api/v2/games/id/42" => Reply::json(
            200,
            r#"{"success":true,"data":{"id":42,"name":"Portal","verified":true}}"#,
        ),
        "/api/v2/games/id/43" => Reply::json(200, r#"{"success":true,"data":{"id":43,"name":""}}"#),
        _ => Reply::json(404, r#"{"success":false,"errors":["Game not found"]}"#),
    })
    .await;
    let client = client(&server);
    let game = client.game(42).await.unwrap();
    assert_eq!((game.id, game.name.as_str()), (42, "Portal"));
    assert_eq!(client.game(99).await, Err(SgdbError::NotFound));
    assert_eq!(
        client.game(43).await.unwrap_err().code(),
        "sgdb.bad_response"
    );
}

#[tokio::test]
async fn http_errors_map_to_typed_errors() {
    let server = MockServer::start(|target| match target {
        "/api/v2/games/id/401" => Reply::json(401, r#"{"success":false,"errors":["bad key"]}"#),
        "/api/v2/games/id/403" => Reply::status(403),
        "/api/v2/games/id/404" => Reply::status(404),
        "/api/v2/games/id/429" => Reply::status(429).with_header("Retry-After", "30"),
        "/api/v2/games/id/4290" => Reply::status(429),
        "/api/v2/games/id/500" => Reply::status(500),
        "/api/v2/games/id/503" => Reply::status(503),
        "/api/v2/games/id/301" => Reply::redirect("http://localhost/elsewhere"),
        _ => Reply::status(418),
    })
    .await;
    let client = client(&server);
    let cases = [
        (401, SgdbError::Unauthorized),
        (403, SgdbError::Unauthorized),
        (404, SgdbError::NotFound),
        (
            429,
            SgdbError::RateLimited {
                retry_after: Some(Duration::from_secs(30)),
            },
        ),
        (4290, SgdbError::RateLimited { retry_after: None }),
        (500, SgdbError::Server { status: 500 }),
        (503, SgdbError::Server { status: 503 }),
        (301, SgdbError::bad("unexpected redirect")),
        (418, SgdbError::bad("unexpected HTTP status")),
    ];
    for (id, expected) in cases {
        let error = client.game(id).await.unwrap_err();
        assert_eq!(error, expected, "{id}");
        assert_safe(&error);
    }
    // The API follows no redirect.
    assert!(server.requests().iter().all(|r| r.target != "/elsewhere"));
}

#[tokio::test]
async fn malformed_json_is_a_bad_response() {
    let server = MockServer::start(|target| match target {
        "/api/v2/games/id/1" => Reply::json(200, r#"{"success":true,"data":{"id":1,"name":"#),
        "/api/v2/games/id/2" => Reply::json(200, r#"{"success":false,"errors":["x"]}"#),
        "/api/v2/games/id/3" => Reply::json(200, r#"{"success":true,"data":[1,2]}"#),
        "/api/v2/games/id/4" => Reply::json(200, "<html>Cloudflare</html>"),
        "/api/v2/games/id/5" => Reply::json(
            200,
            &format!("{}1{}", "[".repeat(10_000), "]".repeat(10_000)),
        ),
        "/api/v2/games/id/6" => Reply::json(200, r#"{"success":true}"#),
        _ => Reply::json(200, r#"{"success":true,"data":{"items":[]}}"#),
    })
    .await;
    let client = client(&server);
    for id in 1..=6 {
        let error = client.game(id).await.unwrap_err();
        assert_eq!(error.code(), "sgdb.bad_response", "{id}");
        assert_safe(&error);
    }
    // A list endpoint that gets an object instead of an array.
    let error = client.search("x").await.unwrap_err();
    assert_eq!(error.code(), "sgdb.bad_response");
}

#[tokio::test]
async fn oversized_json_is_refused_with_or_without_a_length() {
    let limit = Limits::default().max_api_bytes;
    let server = MockServer::start(move |target| {
        let content_length = if target.contains("with-length") {
            Some(limit + 1)
        } else {
            None
        };
        Reply::Generated {
            status: 200,
            headers: vec![("Content-Type", "application/json".into())],
            total: limit + 1,
            content_length,
            stall: None,
        }
    })
    .await;
    let client = client(&server);
    for term in ["with-length", "no-length"] {
        assert_eq!(
            client.search(term).await,
            Err(SgdbError::TooLarge { limit }),
            "{term}"
        );
    }
}

#[tokio::test]
async fn slow_api_response_times_out() {
    let server = MockServer::start(|_| {
        Reply::Delay(
            Duration::from_secs(5),
            Box::new(Reply::json(200, r#"{"success":true,"data":[]}"#)),
        )
    })
    .await;
    let limits = Limits {
        api_timeout: Duration::from_millis(200),
        ..test_limits()
    };
    let started = std::time::Instant::now();
    assert_eq!(
        client_with(&server, limits).search("x").await,
        Err(SgdbError::Timeout)
    );
    assert!(started.elapsed() < Duration::from_secs(3));
}

#[tokio::test]
async fn connection_refused_is_a_network_error() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let client = SgdbClient::for_tests(
        &ApiKey::new(KEY).unwrap(),
        &format!("http://127.0.0.1:{port}/api/v2/"),
        &["localhost"],
        test_limits(),
    )
    .unwrap();
    let error = client.search("x").await.unwrap_err();
    // Windows retries a refused connection for about two seconds, so the connect timeout of the
    // test limits can fire first. Either way the user sees a network problem, not a crash.
    if cfg!(windows) {
        assert!(
            matches!(error, SgdbError::Network | SgdbError::Timeout),
            "{error:?}"
        );
    } else {
        assert_eq!(error, SgdbError::Network);
    }
    assert_safe(&error);
}

#[tokio::test]
async fn asset_lists_are_filtered_and_ranked() {
    // The list URLs only have to pass the allowlist; nothing downloads them here.
    let base = "http://localhost:1";
    let ip = "http://127.0.0.1:1";
    let icons_body = format!(
        r#"{{"success":true,"data":[
            {{"id":1,"width":32,"height":32,"mime":"image/vnd.microsoft.icon","url":"{base}/1.ico","nsfw":false,"humor":false,"epilepsy":false,"score":9}},
            {{"id":2,"width":512,"height":512,"mime":"image/png","url":"{base}/2.png","nsfw":false,"humor":false,"epilepsy":false,"score":0}},
            {{"id":3,"width":1024,"height":1024,"mime":"image/png","url":"{base}/3.png","nsfw":true,"humor":false,"epilepsy":false}},
            {{"id":4,"width":1024,"height":1024,"mime":"image/png","url":"{base}/4.png","nsfw":false,"humor":true,"epilepsy":false}},
            {{"id":5,"width":1024,"height":1024,"mime":"image/png","url":"{base}/5.png","nsfw":false,"humor":false,"epilepsy":true}},
            {{"id":6,"width":1024,"height":1024,"mime":"image/gif","url":"{base}/6.gif","nsfw":false,"humor":false}},
            {{"id":7,"width":1024,"height":1024,"mime":"image/png","url":"https://evil.example/7.png","nsfw":false,"humor":false}},
            {{"id":8,"width":1024,"height":1024,"mime":"image/png","url":"{ip}/8.png","nsfw":false,"humor":false}},
            {{"id":9,"width":1024,"height":1024,"mime":"image/png","url":"{base}/9.png","humor":false}},
            {{"id":10,"width":1024,"height":1024,"mime":"image/png","url":"not a url","nsfw":false,"humor":false}}
        ]}}"#
    );
    let heroes_body = format!(
        r#"{{"success":true,"data":[
            {{"id":20,"width":1920,"height":1080,"mime":"image/jpeg","url":"{base}/20.jpg","nsfw":false,"humor":false,"score":50}},
            {{"id":21,"width":3840,"height":1240,"mime":"image/webp","url":"{base}/21.webp","nsfw":false,"humor":false}},
            {{"id":22,"width":1920,"height":620,"mime":"image/png","url":"{base}/22.png","nsfw":false,"humor":false}},
            {{"id":23,"width":1920,"height":620,"mime":"image/vnd.microsoft.icon","url":"{base}/23.ico","nsfw":false,"humor":false}}
        ]}}"#
    );
    let server = MockServer::start(move |target| {
        if target.starts_with("/api/v2/icons/game/77?") {
            Reply::json(200, &icons_body)
        } else if target.starts_with("/api/v2/heroes/game/77?") {
            Reply::json(200, &heroes_body)
        } else {
            Reply::status(404)
        }
    })
    .await;
    let client = client(&server);

    let icons = client.assets(77, AssetKind::Icon).await.unwrap();
    let ids: Vec<_> = icons.iter().map(|a| a.id).collect();
    assert_eq!(ids, [1, 2]);
    assert!(
        icons
            .iter()
            .all(|a| a.game_id == 77 && a.kind == AssetKind::Icon)
    );
    assert_eq!(best_icon(&icons).unwrap().id, 2);

    let heroes = client.assets(77, AssetKind::Hero).await.unwrap();
    let ids: Vec<_> = heroes.iter().map(|a| a.id).collect();
    assert_eq!(ids, [20, 21, 22]);
    assert_eq!(best_hero(&heroes).unwrap().id, 22);

    let targets: Vec<_> = server.requests().into_iter().map(|r| r.target).collect();
    assert_eq!(
        targets,
        [
            "/api/v2/icons/game/77?types=static&nsfw=false&humor=false&epilepsy=false\
             &mimes=image/png,image/vnd.microsoft.icon",
            "/api/v2/heroes/game/77?types=static&nsfw=false&humor=false&epilepsy=false\
             &mimes=image/png,image/jpeg,image/webp",
        ]
    );
    assert_eq!(
        client.assets(78, AssetKind::Icon).await,
        Err(SgdbError::NotFound)
    );
}

// --- Downloads ---

#[tokio::test]
async fn download_success_sends_no_key() {
    let server = MockServer::start(|_| Reply::png(1000)).await;
    let image = client(&server)
        .download(&asset(AssetKind::Icon, server.localhost_url("/icon/a.png")))
        .await
        .unwrap();
    assert_eq!(image.format, ImageFormat::Png);
    assert_eq!(image.bytes.len(), 1000);
    let request = &server.requests()[0];
    assert_eq!(request.target, "/icon/a.png");
    assert_eq!(request.header("authorization"), None);
    assert_eq!(request.header("referer"), None);
}

#[tokio::test]
async fn download_at_the_cap_succeeds_and_one_byte_over_fails() {
    let cap = 20 * MIB;
    assert_eq!(Limits::default().max_image_bytes, cap);
    let server = MockServer::start(move |target| {
        let (total, content_length) = match target {
            "/exact" => (cap, Some(cap)),
            "/exact-no-length" => (cap, None),
            "/over" => (cap + 1, Some(cap + 1)),
            _ => (cap + 1, None),
        };
        Reply::Generated {
            status: 200,
            headers: vec![("Content-Type", "image/png".into())],
            total,
            content_length,
            stall: None,
        }
    })
    .await;
    let client = client(&server);
    for path in ["/exact", "/exact-no-length"] {
        let image = client
            .download(&asset(AssetKind::Hero, server.localhost_url(path)))
            .await
            .unwrap();
        assert_eq!(image.bytes.len() as u64, cap, "{path}");
    }
    for path in ["/over", "/over-no-length"] {
        let error = client
            .download(&asset(AssetKind::Hero, server.localhost_url(path)))
            .await
            .unwrap_err();
        assert_eq!(error, SgdbError::TooLarge { limit: cap }, "{path}");
    }
}

#[tokio::test]
async fn a_lying_content_length_cannot_pass_the_cap() {
    let server = MockServer::start(|target| {
        let (total, content_length) = match target {
            // Claims 1000 bytes and sends 21 MiB: only 1000 are read.
            "/short-claim" => (21 * MIB, Some(1000)),
            // Claims more than it sends, then closes: a broken body.
            _ => (1000, Some(5000)),
        };
        Reply::Generated {
            status: 200,
            headers: vec![("Content-Type", "image/png".into())],
            total,
            content_length,
            stall: None,
        }
    })
    .await;
    let client = client(&server);
    let image = client
        .download(&asset(
            AssetKind::Icon,
            server.localhost_url("/short-claim"),
        ))
        .await
        .unwrap();
    assert_eq!(image.bytes.len(), 1000);
    let error = client
        .download(&asset(AssetKind::Icon, server.localhost_url("/long-claim")))
        .await
        .unwrap_err();
    assert_eq!(error, SgdbError::Network);
}

#[tokio::test]
async fn redirects_are_checked_against_the_allowlist() {
    // The handler needs the server's own port, which is known only after it starts.
    let port = Arc::new(OnceLock::<u16>::new());
    let port_in_handler = Arc::clone(&port);
    let server = MockServer::start(move |target| {
        let port = *port_in_handler.get().unwrap();
        match target {
            // Same server, but 127.0.0.1 is not on the test allowlist.
            "/to-ip" => Reply::redirect(&format!("http://127.0.0.1:{port}/final.png")),
            "/to-evil" => Reply::redirect("https://evil.example/x.png"),
            "/to-plain-http" => Reply::redirect("http://cdn2.steamgriddb.com/x.png"),
            "/to-file" => Reply::redirect("file:///etc/passwd"),
            "/to-allowed" => Reply::redirect(&format!("http://localhost:{port}/final.png")),
            "/loop" => Reply::redirect(&format!("http://localhost:{port}/loop")),
            "/final.png" => Reply::png(100),
            _ => Reply::status(404),
        }
    })
    .await;
    port.set(server.port()).unwrap();
    let client = client(&server);
    let get = |path: &str| {
        let image = asset(AssetKind::Icon, server.localhost_url(path));
        let client = &client;
        async move { client.download(&image).await }
    };

    assert_eq!(get("/to-ip").await, Err(SgdbError::DisallowedHost));
    assert_eq!(get("/to-evil").await, Err(SgdbError::DisallowedHost));
    assert_eq!(
        get("/to-plain-http").await,
        Err(SgdbError::DisallowedScheme)
    );
    // reqwest never follows a non-HTTP `Location`; it hands back the 302, which is refused.
    assert_eq!(
        get("/to-file").await,
        Err(SgdbError::bad("unexpected redirect"))
    );
    assert_eq!(
        get("/loop").await,
        Err(SgdbError::bad("too many redirects"))
    );
    // `max_redirects` is 3: the first request and three redirects.
    let loops = server
        .requests()
        .iter()
        .filter(|r| r.target == "/loop")
        .count();
    assert_eq!(loops, 4);
    assert_eq!(get("/to-allowed").await.unwrap().bytes.len(), 100);
    // The refused redirect to 127.0.0.1 was never followed.
    let finals = server
        .requests()
        .iter()
        .filter(|r| r.target == "/final.png")
        .count();
    assert_eq!(finals, 1);

    // With redirects turned off (the cloud proxy's setting), even an allowed one is refused.
    let no_redirects = client_with(
        &server,
        Limits {
            max_redirects: 0,
            ..test_limits()
        },
    );
    let error = no_redirects
        .download(&asset(AssetKind::Icon, server.localhost_url("/to-allowed")))
        .await
        .unwrap_err();
    assert_eq!(error, SgdbError::bad("too many redirects"));
}

#[tokio::test]
async fn image_urls_off_the_allowlist_are_refused_before_any_request() {
    let client = production_client();
    for (url, expected) in [
        (
            "http://cdn2.steamgriddb.com/icon/a.png",
            SgdbError::DisallowedScheme,
        ),
        ("https://evil.example/icon/a.png", SgdbError::DisallowedHost),
        (
            "https://169.254.169.254/latest/meta-data",
            SgdbError::DisallowedHost,
        ),
        (
            "https://cdn2.steamgriddb.com:8443/a.png",
            SgdbError::DisallowedHost,
        ),
        (
            "https://a:b@cdn2.steamgriddb.com/a.png",
            SgdbError::DisallowedHost,
        ),
        (
            "cdn2.steamgriddb.com/a.png",
            SgdbError::bad("invalid image URL"),
        ),
    ] {
        let error = client
            .download(&asset(AssetKind::Icon, url.into()))
            .await
            .unwrap_err();
        assert_eq!(error, expected, "{url}");
        assert_safe(&error);
    }

    // The test client allows plain HTTP to loopback only.
    let server = MockServer::start(|_| Reply::png(100)).await;
    let error = client_with(&server, test_limits())
        .download(&asset(
            AssetKind::Icon,
            "http://cdn2.steamgriddb.com/a.png".into(),
        ))
        .await
        .unwrap_err();
    assert_eq!(error, SgdbError::DisallowedScheme);
    assert!(server.requests().is_empty());
}

#[tokio::test]
async fn non_image_downloads_are_refused() {
    let server = MockServer::start(|target| match target {
        "/html" => Reply::Bytes {
            status: 200,
            headers: vec![("Content-Type", "text/html".into())],
            body: b"<html></html>".to_vec(),
        },
        "/no-type" => Reply::Bytes {
            status: 200,
            headers: Vec::new(),
            body: b"\x89PNG\r\n\x1a\n".to_vec(),
        },
        "/lies-png" => Reply::Bytes {
            status: 200,
            headers: vec![("Content-Type", "image/png".into())],
            body: b"<script>alert(1)</script>".to_vec(),
        },
        "/gif" => Reply::Bytes {
            status: 200,
            headers: vec![("Content-Type", "image/gif".into())],
            body: b"GIF89a....".to_vec(),
        },
        // An ICO is fine for an icon, not for a hero.
        "/ico" => Reply::Bytes {
            status: 200,
            headers: vec![("Content-Type", "image/vnd.microsoft.icon".into())],
            body: vec![0, 0, 1, 0, 1, 0, 16, 16],
        },
        "/missing" => Reply::status(404),
        "/forbidden" => Reply::status(403),
        _ => Reply::status(502),
    })
    .await;
    let client = client(&server);
    let get = |kind, path: &str| {
        let image = asset(kind, server.localhost_url(path));
        let client = &client;
        async move { client.download(&image).await }
    };
    for path in ["/html", "/no-type", "/lies-png", "/gif"] {
        assert_eq!(
            get(AssetKind::Icon, path).await,
            Err(SgdbError::bad("not an allowed image type")),
            "{path}"
        );
    }
    assert_eq!(
        get(AssetKind::Icon, "/ico").await.unwrap().format,
        ImageFormat::Ico
    );
    assert_eq!(
        get(AssetKind::Hero, "/ico").await,
        Err(SgdbError::bad("not an allowed image type"))
    );
    assert_eq!(
        get(AssetKind::Icon, "/missing").await,
        Err(SgdbError::NotFound)
    );
    // A CDN 403 is not a key problem.
    assert_eq!(
        get(AssetKind::Icon, "/forbidden").await,
        Err(SgdbError::bad("unexpected HTTP status"))
    );
    assert_eq!(
        get(AssetKind::Icon, "/down").await,
        Err(SgdbError::Server { status: 502 })
    );
}

#[tokio::test]
async fn slow_download_times_out() {
    let server = MockServer::start(|_| Reply::Generated {
        status: 200,
        headers: vec![("Content-Type", "image/png".into())],
        total: 100_000,
        content_length: Some(100_000),
        stall: Some(Duration::from_secs(5)),
    })
    .await;
    let limits = Limits {
        download_timeout: Duration::from_millis(300),
        ..test_limits()
    };
    let started = std::time::Instant::now();
    let error = client_with(&server, limits)
        .download(&asset(AssetKind::Hero, server.localhost_url("/slow.png")))
        .await
        .unwrap_err();
    assert_eq!(error, SgdbError::Timeout);
    assert!(started.elapsed() < Duration::from_secs(3));
}

// --- The client as a whole ---

#[tokio::test]
async fn debug_output_has_no_key() {
    let server = MockServer::start(|_| Reply::status(500)).await;
    let client = client(&server);
    assert!(!format!("{client:?}").contains(KEY));
    assert!(!format!("{:?}", production_client()).contains(KEY));
}

#[tokio::test]
async fn works_as_a_trait_object() {
    let server = MockServer::start(|_| {
        Reply::json(200, r#"{"success":true,"data":{"id":3,"name":"Doom"}}"#)
    })
    .await;
    let source: Arc<dyn SgdbSource> = Arc::new(client(&server));
    assert_eq!(source.game(3).await.unwrap().name, "Doom");
}
