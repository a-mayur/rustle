//! End-to-end API tests over real HTTP.

#[path = "../../rustle-core/tests/common/server.rs"]
mod server;

use std::sync::Arc;
use std::time::Duration;

use reqwest::StatusCode;
use rustle_api::{AppState, Auth, router};
use rustle_core::{Engine, EngineConfig, Manager};
use serde_json::{Value, json};

const MB: u64 = 1024 * 1024;
const PASSWORD: &str = "correct horse";

struct Api {
    base: String,
    http: reqwest::Client,
    dir: std::path::PathBuf,
}

async fn start(name: &str) -> Api {
    let dir = std::env::temp_dir().join(format!("rustle-api-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("dl")).unwrap();
    let db = dir.join("rustle.db");
    let auth = Auth::open(&db).unwrap();
    auth.set_password(PASSWORD).unwrap();
    let client = reqwest::Client::builder().no_proxy();
    let engine = Engine::new(client, &db, EngineConfig::default()).unwrap();
    let manager = Manager::new(engine, &dir.join("dl")).unwrap();
    let state = Arc::new(AppState {
        manager,
        auth: Arc::new(auth),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router(state)).await.unwrap() });
    Api {
        base,
        http: reqwest::Client::builder().no_proxy().build().unwrap(),
        dir,
    }
}

impl Api {
    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    /// Sign in and return the session cookie header value.
    async fn login(&self) -> String {
        let r = self
            .http
            .post(self.url("/api/login"))
            .json(&json!({ "password": PASSWORD }))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::NO_CONTENT);
        let set = r.headers()["set-cookie"].to_str().unwrap().to_string();
        assert!(
            set.contains("HttpOnly") && set.contains("SameSite=Strict"),
            "{set}"
        );
        set.split(';').next().unwrap().to_string()
    }

    async fn get(&self, path: &str, cookie: &str) -> reqwest::Response {
        self.http
            .get(self.url(path))
            .header("cookie", cookie)
            .send()
            .await
            .unwrap()
    }

    async fn post(&self, path: &str, cookie: &str, body: Value) -> reqwest::Response {
        self.http
            .post(self.url(path))
            .header("cookie", cookie)
            .json(&body)
            .send()
            .await
            .unwrap()
    }
}

#[tokio::test]
async fn requires_sign_in() {
    let api = start("signin").await;
    assert_eq!(
        api.http
            .get(api.url("/api/health"))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        api.get("/api/downloads", "").await.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        api.get("/api/downloads", "rustle_session=forged")
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let wrong = api
        .post("/api/login", "", json!({ "password": "nope nope" }))
        .await;
    assert_eq!(wrong.status(), StatusCode::UNAUTHORIZED);
    let body: Value = wrong.json().await.unwrap();
    assert_eq!(body["error"], "wrong password");

    let cookie = api.login().await;
    assert_eq!(
        api.get("/api/downloads", &cookie).await.status(),
        StatusCode::OK
    );
    assert_eq!(
        api.post("/api/logout", &cookie, json!({})).await.status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        api.get("/api/downloads", &cookie).await.status(),
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn download_lifecycle() {
    let src = server::Server::start(server::Config::new(4 * MB), 0);
    let api = start("lifecycle").await;
    let cookie = api.login().await;

    let probe: Value = api
        .post("/api/probe", &cookie, json!({ "url": src.url("f.bin") }))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(probe["total"], 4 * MB);
    assert_eq!(probe["ranges"], true);
    assert_eq!(probe["resumable"], true);

    let r = api
        .post(
            "/api/downloads",
            &cookie,
            json!({ "url": src.url("f.bin"), "connections": 4 }),
        )
        .await;
    assert_eq!(r.status(), StatusCode::CREATED);
    let job: Value = r.json().await.unwrap();
    let id = job["id"].as_i64().unwrap();
    assert_eq!(job["file_name"], "f.bin");

    let mut status = Value::Null;
    for _ in 0..100 {
        let j: Value = api
            .get(&format!("/api/downloads/{id}"), &cookie)
            .await
            .json()
            .await
            .unwrap();
        status = j["status"].clone();
        if status == "done" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(status, "done");
    server::verify_file(&api.dir.join("dl/f.bin"), 4 * MB);

    let dup = api
        .post(
            "/api/downloads",
            &cookie,
            json!({ "url": src.url("f.bin") }),
        )
        .await;
    assert_eq!(dup.status(), StatusCode::CONFLICT);
    let bad = api
        .post(
            "/api/downloads",
            &cookie,
            json!({ "url": src.url("x"), "file_name": "../x" }),
        )
        .await;
    assert_eq!(bad.status(), StatusCode::BAD_REQUEST);
    let resume = api
        .post(&format!("/api/downloads/{id}/resume"), &cookie, json!({}))
        .await;
    assert_eq!(resume.status(), StatusCode::BAD_REQUEST);

    let del = api
        .http
        .delete(api.url(&format!("/api/downloads/{id}?delete_file=true")))
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(del.status(), StatusCode::NO_CONTENT);
    assert!(!api.dir.join("dl/f.bin").exists());
    assert_eq!(
        api.get(&format!("/api/downloads/{id}"), &cookie)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn api_tokens_are_limited_to_downloads() {
    let api = start("tokens").await;
    let cookie = api.login().await;
    let r = api
        .post("/api/tokens", &cookie, json!({ "name": "firefox" }))
        .await;
    assert_eq!(r.status(), StatusCode::CREATED);
    let created: Value = r.json().await.unwrap();
    let token = created["token"].as_str().unwrap().to_string();
    let bearer = |req: reqwest::RequestBuilder| req.bearer_auth(&token);

    let list = bearer(api.http.get(api.url("/api/downloads")))
        .send()
        .await
        .unwrap();
    assert_eq!(list.status(), StatusCode::OK);
    let more = bearer(api.http.post(api.url("/api/tokens")))
        .json(&json!({ "name": "x" }))
        .send()
        .await
        .unwrap();
    assert_eq!(more.status(), StatusCode::FORBIDDEN);

    let tokens: Value = api.get("/api/tokens", &cookie).await.json().await.unwrap();
    assert_eq!(tokens.as_array().unwrap().len(), 1);
    assert!(tokens[0].get("token").is_none(), "token listed in clear");
    let id = created["id"].as_i64().unwrap();
    let revoke = api
        .http
        .delete(api.url(&format!("/api/tokens/{id}")))
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(revoke.status(), StatusCode::NO_CONTENT);
    let after = bearer(api.http.get(api.url("/api/downloads")))
        .send()
        .await
        .unwrap();
    assert_eq!(after.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn settings_need_a_session_and_are_validated() {
    let api = start("settings").await;
    let cookie = api.login().await;
    let before: Value = api
        .get("/api/settings", &cookie)
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(before["connections"], 8);
    assert_eq!(before["speed_limit"], Value::Null);
    let put = async |body: Value| {
        api.http
            .put(api.url("/api/settings"))
            .header("cookie", &cookie)
            .json(&body)
            .send()
            .await
            .unwrap()
    };
    let ok = put(json!({ "connections": 16, "folder": "iso", "speed_limit": 5_000_000 })).await;
    assert_eq!(ok.status(), StatusCode::OK);
    let after: Value = ok.json().await.unwrap();
    assert_eq!(after["speed_limit"], 5_000_000);
    let bad = put(json!({ "connections": 8, "folder": "/etc", "speed_limit": null })).await;
    assert_eq!(bad.status(), StatusCode::BAD_REQUEST);

    let r = api
        .post("/api/tokens", &cookie, json!({ "name": "t" }))
        .await;
    let token: Value = r.json().await.unwrap();
    let denied = api
        .http
        .get(api.url("/api/settings"))
        .bearer_auth(token["token"].as_str().unwrap())
        .send()
        .await
        .unwrap();
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn password_change_signs_out_other_sessions() {
    let api = start("password").await;
    let a = api.login().await;
    let b = api.login().await;
    let wrong = api
        .post(
            "/api/password",
            &a,
            json!({ "current": "bad", "new": "battery staple" }),
        )
        .await;
    assert_eq!(wrong.status(), StatusCode::UNAUTHORIZED);
    let short = api
        .post(
            "/api/password",
            &a,
            json!({ "current": PASSWORD, "new": "short" }),
        )
        .await;
    assert_eq!(short.status(), StatusCode::BAD_REQUEST);
    let ok = api
        .post(
            "/api/password",
            &a,
            json!({ "current": PASSWORD, "new": "battery staple" }),
        )
        .await;
    assert_eq!(ok.status(), StatusCode::NO_CONTENT);
    let fresh = ok.headers()["set-cookie"]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();

    assert_eq!(
        api.get("/api/downloads", &b).await.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        api.get("/api/downloads", &fresh).await.status(),
        StatusCode::OK
    );
}

#[tokio::test]
async fn the_password_can_be_changed_while_sign_in_is_blocked() {
    let api = start("blocked").await;
    let cookie = api.login().await;
    for _ in 0..10 {
        api.post("/api/login", "", json!({ "password": "bad" }))
            .await;
    }
    let blocked = api
        .post("/api/login", "", json!({ "password": PASSWORD }))
        .await;
    assert_eq!(blocked.status(), StatusCode::TOO_MANY_REQUESTS);

    let changed = api
        .post(
            "/api/password",
            &cookie,
            json!({ "current": PASSWORD, "new": "battery staple" }),
        )
        .await;
    assert_eq!(changed.status(), StatusCode::NO_CONTENT);
    let fresh = changed.headers()["set-cookie"].to_str().unwrap();
    let list = api.get("/api/downloads", fresh.split(';').next().unwrap());
    assert_eq!(list.await.status(), StatusCode::OK);
}

#[tokio::test]
async fn pause_asks_before_it_deletes_data() {
    let mut cfg = server::Config::new(8 * MB);
    cfg.rate = MB / 2;
    cfg.etag = None;
    let src = server::Server::start(cfg, 0);
    let api = start("noresume").await;
    let cookie = api.login().await;
    let url = json!({ "url": src.url("f.bin"), "connections": 4 });
    let probe = api.post("/api/probe", &cookie, url.clone()).await;
    let probe: Value = probe.json().await.unwrap();
    assert_eq!(
        (&probe["ranges"], &probe["resumable"]),
        (&json!(true), &json!(false))
    );

    api.post("/api/downloads", &cookie, url).await;
    let mut downloaded = json!(0);
    while downloaded == 0 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        let job = api.get("/api/downloads/1", &cookie).await;
        downloaded = job.json::<Value>().await.unwrap()["downloaded"].clone();
    }
    let refused = api.post("/api/downloads/1/pause", &cookie, json!({})).await;
    assert_eq!(refused.status(), StatusCode::CONFLICT);
    let paused = api
        .post("/api/downloads/1/pause?discard=true", &cookie, json!({}))
        .await;
    assert_eq!(paused.status(), StatusCode::OK);
}

/// A closed browser tab drops its request, which must not leave the work half done.
#[tokio::test]
async fn a_pause_is_finished_when_the_browser_goes_away() {
    let mut cfg = server::Config::new(64 * MB);
    cfg.rate = MB / 4; // it must not finish during the test
    let src = server::Server::start(cfg, 0);
    let api = start("gone").await;
    let cookie = api.login().await;
    api.post(
        "/api/downloads",
        &cookie,
        json!({ "url": src.url("f.bin") }),
    )
    .await;
    for i in 0..60 {
        tokio::time::sleep(Duration::from_millis(40)).await;
        let pause = api.post("/api/downloads/1/pause", &cookie, json!({}));
        let _ = tokio::time::timeout(Duration::from_micros(300 + 100 * i), pause).await;
        tokio::time::sleep(Duration::from_millis(60)).await;
        let job = api.get("/api/downloads/1", &cookie).await;
        let job: Value = job.json().await.unwrap();
        // Either the pause never arrived, or it is complete.
        let action = if job["status"] == "running" {
            "pause"
        } else {
            "resume"
        };
        let r = api
            .post(&format!("/api/downloads/1/{action}"), &cookie, json!({}))
            .await;
        assert_eq!(r.status(), StatusCode::OK, "try {i}: {action} of {job}");
        if action == "pause" {
            api.post("/api/downloads/1/resume", &cookie, json!({}))
                .await;
        }
    }
}

#[tokio::test]
async fn websocket_streams_downloads() {
    use tokio_tungstenite::tungstenite::Message;
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;

    let api = start("ws").await;
    let cookie = api.login().await;
    let ws_url = api.url("/api/events").replacen("http", "ws", 1);

    let unauth = tokio_tungstenite::connect_async(ws_url.as_str()).await;
    assert!(unauth.is_err(), "websocket opened without sign-in");

    let mut req = ws_url.as_str().into_client_request().unwrap();
    req.headers_mut().insert("cookie", cookie.parse().unwrap());
    let (mut ws, _) = tokio_tungstenite::connect_async(req).await.unwrap();
    use futures_util::StreamExt;
    let msg = tokio::time::timeout(Duration::from_secs(3), ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let Message::Text(text) = msg else {
        panic!("not text: {msg:?}")
    };
    let v: Value = serde_json::from_str(&text).unwrap();
    assert!(v["downloads"].is_array(), "{v}");

    // The same list is not sent again, but the connection stays in use.
    let idle = tokio::time::timeout(Duration::from_secs(3), ws.next());
    let idle = idle.await.unwrap().unwrap().unwrap();
    assert!(idle.is_ping(), "{idle:?}");

    api.post("/api/logout", &cookie, json!({})).await;
    let closed = tokio::time::timeout(Duration::from_secs(4), async {
        while let Some(Ok(_)) = ws.next().await {}
    });
    assert!(closed.await.is_ok(), "stream continued after sign-out");
}
