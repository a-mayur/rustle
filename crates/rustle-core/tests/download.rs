//! Integration tests against the local test server.

mod common;

use std::cell::Cell;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use common::server::{Config, Server, verify_file};
use rustle_core::{Engine, EngineConfig, Error, Options, Status, part_path};

const MB: u64 = 1024 * 1024;

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("rustle-test-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn engine(d: &std::path::Path, config: EngineConfig) -> Engine {
    let client = reqwest::Client::builder()
        .no_proxy()
        .read_timeout(Duration::from_secs(10));
    Engine::new(client, &d.join("state.db"), config).unwrap()
}

fn opts(connections: usize) -> Options {
    Options {
        connections,
        ..Options::default()
    }
}

#[tokio::test]
async fn parallel_download_is_correct() {
    let s = Server::start(Config::new(8 * MB + 123), 0);
    let d = dir("parallel");
    let e = engine(&d, EngineConfig::default());
    let dest = d.join("f.bin");

    let n = e
        .download(&s.url("f.bin"), &dest, opts(8), |_| {})
        .await
        .unwrap();

    assert_eq!(n, 8 * MB + 123);
    verify_file(&dest, 8 * MB + 123);
    assert!(!part_path(&dest).exists());
    assert!(s.peak_connections() > 1, "peak {}", s.peak_connections());
    let list = e.list().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].status, Status::Done);
}

#[tokio::test]
async fn server_without_ranges_uses_one_connection() {
    let mut cfg = Config::new(3 * MB);
    cfg.ranges = false;
    let s = Server::start(cfg, 0);
    let d = dir("noranges");
    let e = engine(&d, EngineConfig::default());
    let dest = d.join("f.bin");

    let mut peak = 0;
    e.download(&s.url("f.bin"), &dest, opts(8), |p| {
        peak = peak.max(p.connections)
    })
    .await
    .unwrap();

    verify_file(&dest, 3 * MB);
    assert!(peak <= 1, "peak {peak}");
}

#[tokio::test]
async fn dropped_connection_is_retried() {
    let mut cfg = Config::new(4 * MB);
    cfg.fail_after = Some(100_000);
    let s = Server::start(cfg, 0);
    let d = dir("retry");
    let e = engine(&d, EngineConfig::default());
    let dest = d.join("f.bin");

    e.download(&s.url("f.bin"), &dest, opts(4), |_| {})
        .await
        .unwrap();

    assert_eq!(s.failures(), 1);
    verify_file(&dest, 4 * MB);
}

#[tokio::test]
async fn interrupted_download_resumes() {
    let mut cfg = Config::new(6 * MB);
    cfg.rate = MB; // per connection: 4 connections need about 1.5 s for the whole file
    let s = Server::start(cfg, 0);
    let d = dir("resume");
    let dest = d.join("f.bin");
    let url = s.url("f.bin");
    {
        let e = engine(&d, EngineConfig::default());
        // Dropping the future mid-download is what a crash looks like: no cleanup runs.
        let r = tokio::time::timeout(
            Duration::from_millis(1100),
            e.download(&url, &dest, opts(4), |_| {}),
        )
        .await;
        assert!(r.is_err(), "download should still be running");
    }
    assert!(part_path(&dest).exists());
    let e = engine(&d, EngineConfig::default());
    let saved = e.list().unwrap()[0].downloaded;
    assert!(saved > 0, "nothing saved before interrupt");

    s.set_rate(0);
    let mut first = None;
    e.download(&url, &dest, opts(4), |p| {
        first.get_or_insert(p.downloaded);
    })
    .await
    .unwrap();

    verify_file(&dest, 6 * MB);
    assert!(first.unwrap() >= saved, "resume restarted from 0");
}

#[tokio::test]
async fn changed_remote_file_discards_partial() {
    let mut cfg = Config::new(6 * MB);
    cfg.rate = MB;
    let s = Server::start(cfg, 0);
    let d = dir("changed");
    let dest = d.join("f.bin");
    let url = s.url("f.bin");
    let e = engine(&d, EngineConfig::default());
    let _ = tokio::time::timeout(
        Duration::from_millis(1100),
        e.download(&url, &dest, opts(4), |_| {}),
    )
    .await;
    assert!(part_path(&dest).exists());

    s.set_etag("\"v2\"");
    let err = e.download(&url, &dest, opts(4), |_| {}).await.unwrap_err();

    assert!(matches!(err, Error::FileChanged), "{err}");
    assert!(!part_path(&dest).exists());
    assert!(e.list().unwrap().is_empty());
}

#[tokio::test]
async fn per_host_cap_is_respected() {
    let mut cfg = Config::new(4 * MB);
    cfg.rate = 8 * MB;
    let s = Server::start(cfg, 0);
    let d = dir("perhost");
    let e = engine(
        &d,
        EngineConfig {
            per_host: 2,
            limit: None,
        },
    );
    let (ua, ub, da, db) = (
        s.url("a.bin"),
        s.url("b.bin"),
        d.join("a.bin"),
        d.join("b.bin"),
    );
    // Server-side counts lag behind closed connections, so sum the engine's own live counts.
    let (now_a, now_b, peak) = (Cell::new(0), Cell::new(0), Cell::new(0));
    let (a, b) = tokio::join!(
        e.download(&ua, &da, opts(8), |p| {
            now_a.set(p.connections);
            peak.set(peak.get().max(now_a.get() + now_b.get()));
        }),
        e.download(&ub, &db, opts(8), |p| {
            now_b.set(p.connections);
            peak.set(peak.get().max(now_a.get() + now_b.get()));
        }),
    );
    a.unwrap();
    b.unwrap();
    assert!((1..=2).contains(&peak.get()), "peak {}", peak.get());
    verify_file(&d.join("a.bin"), 4 * MB);
}

#[tokio::test]
async fn speed_limit_is_respected() {
    let s = Server::start(Config::new(4 * MB), 0);
    let d = dir("limit");
    let e = engine(&d, EngineConfig::default());
    let start = Instant::now();

    e.download(
        &s.url("f.bin"),
        &d.join("f.bin"),
        Options {
            connections: 4,
            limit: Some(2 * MB),
        },
        |_| {},
    )
    .await
    .unwrap();

    // 2 MB burst, then 2 MB at 2 MB/s.
    let t = start.elapsed().as_secs_f64();
    assert!(t >= 0.9, "took {t}s");
}

#[tokio::test]
async fn http_error_leaves_no_file() {
    let s = Server::start(Config::new(MB), 0);
    let d = dir("404");
    let e = engine(&d, EngineConfig::default());
    let dest = d.join("f.bin");

    let err = e
        .download(&s.url("missing"), &dest, opts(8), |_| {})
        .await
        .unwrap_err();

    assert!(matches!(err, Error::Status(s) if s == 404), "{err}");
    assert!(!dest.exists());
    assert!(!part_path(&dest).exists());
}

#[tokio::test]
async fn refuses_to_overwrite() {
    let d = dir("exists");
    let e = engine(&d, EngineConfig::default());
    let dest = d.join("f.bin");
    std::fs::write(&dest, b"keep me").unwrap();

    let err = e
        .download("http://127.0.0.1:9/f.bin", &dest, opts(8), |_| {})
        .await
        .unwrap_err();

    assert!(matches!(err, Error::Exists(_)), "{err}");
    assert_eq!(std::fs::read(&dest).unwrap(), b"keep me");
}

#[tokio::test]
async fn unknown_part_file_is_not_touched() {
    let s = Server::start(Config::new(MB), 0);
    let d = dir("unknownpart");
    let e = engine(&d, EngineConfig::default());
    let dest = d.join("f.bin");
    std::fs::write(part_path(&dest), b"not ours").unwrap();

    let err = e
        .download(&s.url("f.bin"), &dest, opts(8), |_| {})
        .await
        .unwrap_err();

    assert!(matches!(err, Error::UnknownPart(_)), "{err}");
    assert_eq!(std::fs::read(part_path(&dest)).unwrap(), b"not ours");
}

#[tokio::test]
async fn invalid_options_are_rejected() {
    let d = dir("invalid");
    let e = engine(&d, EngineConfig::default());
    for o in [
        opts(0),
        opts(33),
        Options {
            connections: 8,
            limit: Some(0),
        },
    ] {
        let err = e
            .download("http://127.0.0.1:9/f", &d.join("f"), o, |_| {})
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Invalid(_)), "{err}");
    }
}
