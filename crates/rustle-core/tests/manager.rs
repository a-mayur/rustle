//! Manager tests: many downloads, pause, resume, remove, restart.

mod common;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use common::server::{Config, Server, verify_file};
use rustle_core::{Engine, EngineConfig, Error, JobStatus, Manager, Settings, part_path};

const MB: u64 = 1024 * 1024;

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("rustle-mgr-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(d.join("dl")).unwrap();
    d
}

fn manager(d: &Path) -> Arc<Manager> {
    let client = reqwest::Client::builder()
        .no_proxy()
        .read_timeout(Duration::from_secs(10));
    let engine = Engine::new(client, &d.join("state.db"), EngineConfig::default()).unwrap();
    Manager::new(engine, &d.join("dl")).unwrap()
}

async fn wait_for(m: &Manager, id: i64, status: JobStatus) -> rustle_core::Job {
    for _ in 0..200 {
        let j = m.get(id).unwrap();
        if j.status == status {
            return j;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!(
        "job {id} never reached {status:?}: {:?}",
        m.get(id).unwrap()
    );
}

#[tokio::test]
async fn downloads_run_in_parallel_and_finish() {
    let s = Server::start(Config::new(3 * MB), 0);
    let d = dir("parallel");
    let m = manager(&d);

    let a = m.add(&s.url("a.bin"), None, None, Some(4)).unwrap();
    let b = m.add(&s.url("x"), Some("b.bin"), None, Some(4)).unwrap();
    assert_eq!(a.status, JobStatus::Running);

    let a = wait_for(&m, a.id, JobStatus::Done).await;
    wait_for(&m, b.id, JobStatus::Done).await;
    assert_eq!(a.downloaded, 3 * MB);
    assert_eq!(a.total, Some(3 * MB));
    verify_file(&d.join("dl/a.bin"), 3 * MB);
    verify_file(&d.join("dl/b.bin"), 3 * MB);
    assert_eq!(m.list().unwrap().len(), 2);
}

#[tokio::test]
async fn pause_resume_and_restart() {
    let mut cfg = Config::new(8 * MB);
    cfg.rate = MB / 2; // 4 connections: about 4 s for the whole file
    let s = Server::start(cfg, 0);
    let d = dir("pause");
    let (url, dd) = (s.url("f.bin"), d.clone());
    // Run the first half on its own runtime; dropping that runtime kills its tasks
    // the way a process exit does.
    let id = std::thread::spawn(move || {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let m = manager(&dd);
            let job = m.add(&url, None, None, Some(4)).unwrap();
            tokio::time::sleep(Duration::from_millis(1300)).await;
            let paused = m.pause(job.id).await.unwrap();
            assert_eq!(paused.status, JobStatus::Paused);
            assert!(paused.downloaded > 0, "nothing saved before pause");
            assert!(matches!(m.pause(job.id).await, Err(Error::Invalid(_))));
            m.resume(job.id).unwrap();
            tokio::time::sleep(Duration::from_millis(1300)).await;
            job.id
        })
    })
    .join()
    .unwrap();

    let m = manager(&d);
    let before = m.get(id).unwrap();
    assert_eq!(before.status, JobStatus::Running);
    assert!(before.downloaded > 0);
    s.set_rate(0);
    assert_eq!(m.restore().unwrap(), 1);
    wait_for(&m, id, JobStatus::Done).await;
    verify_file(&d.join("dl/f.bin"), 8 * MB);
}

#[tokio::test]
async fn remove_deletes_partial_data_and_keeps_finished_files() {
    let mut cfg = Config::new(6 * MB);
    cfg.rate = MB;
    let s = Server::start(cfg, 0);
    let d = dir("remove");
    let m = manager(&d);

    let running = m.add(&s.url("p.bin"), None, None, Some(4)).unwrap();
    tokio::time::sleep(Duration::from_millis(1300)).await;
    m.remove(running.id, false).await.unwrap();
    assert!(!part_path(&d.join("dl/p.bin")).exists());
    assert!(matches!(m.get(running.id), Err(Error::NotFound(_))));

    s.set_rate(0);
    let done = m.add(&s.url("k.bin"), None, None, Some(4)).unwrap();
    wait_for(&m, done.id, JobStatus::Done).await;
    m.remove(done.id, false).await.unwrap();
    assert!(
        d.join("dl/k.bin").exists(),
        "finished file deleted without delete_file"
    );

    let done = m.add(&s.url("z.bin"), None, None, Some(4)).unwrap();
    wait_for(&m, done.id, JobStatus::Done).await;
    m.remove(done.id, true).await.unwrap();
    assert!(!d.join("dl/z.bin").exists());
}

#[tokio::test]
async fn failures_are_reported_and_retryable() {
    let s = Server::start(Config::new(MB), 0);
    let d = dir("fail");
    let m = manager(&d);

    let job = m
        .add(&s.url("missing"), Some("m.bin"), None, Some(4))
        .unwrap();
    let failed = wait_for(&m, job.id, JobStatus::Failed).await;
    assert!(failed.error.unwrap().contains("404"));
    m.resume(job.id).unwrap();
    wait_for(&m, job.id, JobStatus::Failed).await;
}

#[tokio::test]
async fn settings_apply_to_new_and_running_downloads() {
    let s = Server::start(Config::new(6 * MB), 0);
    let d = dir("settings");
    let m = manager(&d);
    assert_eq!(m.settings().unwrap(), Settings::default());
    let slow = Settings {
        connections: 3,
        folder: "iso/linux".into(),
        speed_limit: Some(MB),
    };
    m.set_settings(&slow).unwrap();
    for bad in [
        Settings {
            connections: 0,
            ..slow.clone()
        },
        Settings {
            folder: "../out".into(),
            ..slow.clone()
        },
        Settings {
            speed_limit: Some(0),
            ..slow.clone()
        },
        Settings {
            speed_limit: Some(u64::MAX),
            ..slow.clone()
        },
    ] {
        assert!(m.set_settings(&bad).is_err(), "{bad:?}");
    }

    let job = m.add(&s.url("f.bin"), None, None, None).unwrap();
    assert_eq!((job.connections, job.folder.as_str()), (3, "iso/linux"));
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let running = m.get(job.id).unwrap();
    // 6 MB at 1 MB/s with a 1 MB burst takes about 5 s.
    assert_eq!(running.status, JobStatus::Running, "limit not applied");
    assert_eq!(running.segments.first().unwrap().start, 0);
    assert_eq!(running.segments.last().unwrap().end, 6 * MB);

    m.set_settings(&Settings {
        speed_limit: None,
        ..slow.clone()
    })
    .unwrap();
    let start = std::time::Instant::now();
    wait_for(&m, job.id, JobStatus::Done).await;
    assert!(start.elapsed() < Duration::from_secs(2), "still limited");
    verify_file(&d.join("dl/iso/linux/f.bin"), 6 * MB);

    // An explicit folder wins, and settings survive a restart.
    let top = m.add(&s.url("g.bin"), None, Some(""), None).unwrap();
    assert_eq!(top.folder, "");
    wait_for(&m, top.id, JobStatus::Done).await;
    assert_eq!(manager(&d).settings().unwrap().connections, 3);
}

#[tokio::test]
async fn bad_input_is_rejected() {
    let d = dir("bad");
    let m = manager(&d);
    std::fs::write(d.join("dl/exists.bin"), b"x").unwrap();
    let url = "http://127.0.0.1:9/f.bin";
    for (u, name, conns) in [
        ("ftp://x/f", None, 4),
        ("not a url", None, 4),
        ("http://x/", None, 4),
        (url, Some("../escape"), 4),
        (url, None, 0),
        (url, None, 33),
    ] {
        assert!(
            matches!(m.add(u, name, None, Some(conns)), Err(Error::Invalid(_))),
            "{u} {name:?} {conns}"
        );
    }
    assert!(matches!(
        m.add(url, Some("exists.bin"), None, Some(4)),
        Err(Error::Exists(_))
    ));
    m.add(url, Some("dup.bin"), None, Some(4)).unwrap();
    assert!(matches!(
        m.add(url, Some("dup.bin"), None, Some(4)),
        Err(Error::Exists(_))
    ));
}
