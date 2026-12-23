//! Runs many downloads at once on top of `Engine`: add, pause, resume, remove, list.
//! Jobs are stored in SQLite, so running downloads restart after the process restarts.

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use crate::{
    DEFAULT_CONNECTIONS, Engine, Error, MAX_CONNECTIONS, Progress, Range, file_name_from_url,
    part_path,
};

/// Pause between two tries while the server is busy or cannot be reached.
const OUTAGE_RETRY: Duration = Duration::from_millis(if cfg!(test) { 200 } else { 30_000 });

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum JobStatus {
    Running,
    Paused,
    Failed,
    Done,
}

impl JobStatus {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            JobStatus::Running => "running",
            JobStatus::Paused => "paused",
            JobStatus::Failed => "failed",
            JobStatus::Done => "done",
        }
    }

    pub(crate) fn parse(s: &str) -> Self {
        match s {
            "running" => JobStatus::Running,
            "paused" => JobStatus::Paused,
            "done" => JobStatus::Done,
            _ => JobStatus::Failed,
        }
    }
}

/// A download as shown to users.
#[derive(Debug, Clone, Serialize)]
pub struct Job {
    pub id: i64,
    pub url: String,
    pub file_name: String,
    /// Folder inside the downloads directory, `/`-separated; empty for the directory itself.
    pub folder: String,
    pub status: JobStatus,
    /// Why the download failed, or why a running one waits for the server.
    pub error: Option<String>,
    pub connections: usize,
    pub total: Option<u64>,
    pub downloaded: u64,
    /// Bytes per second, averaged over the last few seconds.
    pub speed: u64,
    /// Connections transferring data right now.
    pub active_connections: usize,
    /// Live byte ranges; empty unless the download is running.
    pub segments: Vec<Range>,
    /// Unix time in seconds.
    pub created_at: i64,
}

/// Defaults for new downloads, and the speed limit across all downloads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    pub connections: usize,
    /// Folder inside the downloads directory, `/`-separated; empty for the directory itself.
    pub folder: String,
    /// Bytes per second; `None` means unlimited.
    pub speed_limit: Option<u64>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            connections: DEFAULT_CONNECTIONS,
            folder: String::new(),
            speed_limit: None,
        }
    }
}

struct Live {
    task: JoinHandle<()>,
    /// Asks the download to save its progress and stop.
    stop: oneshot::Sender<()>,
    /// Why the server cannot be reached, while waiting for the next try.
    waiting: Option<String>,
    progress: Option<Progress>,
    speed: u64,
    sample: Option<(Instant, u64)>,
}

pub struct Manager {
    engine: Engine,
    dir: RwLock<PathBuf>,
    live: Mutex<HashMap<i64, Live>>,
}

impl Manager {
    /// Downloads are saved in `downloads_dir`. Applies the stored speed limit.
    pub fn new(engine: Engine, downloads_dir: &Path) -> Result<Arc<Self>, Error> {
        engine.store().delete_leftovers()?;
        if let Some(s) = engine.store().settings()? {
            engine.set_limit(s.speed_limit)?;
        }
        Ok(Arc::new(Manager {
            engine,
            dir: RwLock::new(std::path::absolute(downloads_dir)?),
            live: Mutex::new(HashMap::new()),
        }))
    }

    pub fn engine(&self) -> &Engine {
        &self.engine
    }

    /// The directory every download is saved under.
    pub fn downloads_dir(&self) -> PathBuf {
        self.dir.read().unwrap().clone()
    }

    /// Save new downloads under `dir`. Existing downloads keep their place.
    pub fn set_downloads_dir(&self, dir: &Path) -> Result<(), Error> {
        *self.dir.write().unwrap() = std::path::absolute(dir)?;
        Ok(())
    }

    pub fn settings(&self) -> Result<Settings, Error> {
        Ok(self.engine.store().settings()?.unwrap_or_default())
    }

    /// Store new settings. The speed limit applies to running downloads at once.
    pub fn set_settings(&self, s: &Settings) -> Result<(), Error> {
        validate_connections(s.connections)?;
        validate_folder(&s.folder)?;
        // SQLite integers are signed.
        if s.speed_limit.is_some_and(|l| i64::try_from(l).is_err()) {
            return Err(Error::Invalid("speed limit is too large".into()));
        }
        self.engine.set_limit(s.speed_limit)?;
        self.engine.store().save_settings(s)?;
        Ok(())
    }

    /// Restart the jobs that were running when the process stopped.
    pub fn restore(self: &Arc<Self>) -> Result<usize, Error> {
        let running: Vec<_> = self
            .engine
            .store()
            .jobs(None)?
            .into_iter()
            .filter(|(j, _)| j.status == JobStatus::Running)
            .collect();
        for (j, dest) in &running {
            self.spawn(j.id, j.url.clone(), dest.clone(), j.connections);
        }
        Ok(running.len())
    }

    /// Start a new download. `file_name` defaults to the last URL path segment;
    /// `folder` and `connections` default to the stored settings.
    pub fn add(
        self: &Arc<Self>,
        url: &str,
        file_name: Option<&str>,
        folder: Option<&str>,
        connections: Option<usize>,
    ) -> Result<Job, Error> {
        let parsed =
            reqwest::Url::parse(url).map_err(|e| Error::Invalid(format!("invalid URL: {e}")))?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err(Error::Invalid(
                "only http and https URLs are supported".into(),
            ));
        }
        let defaults = self.settings()?;
        let connections = connections.unwrap_or(defaults.connections);
        validate_connections(connections)?;
        let folder = folder.unwrap_or(&defaults.folder);
        validate_folder(folder)?;
        let name = match file_name {
            Some(n) => n.to_string(),
            None => file_name_from_url(url).ok_or_else(|| {
                Error::Invalid("cannot derive a file name from the URL; give one".into())
            })?,
        };
        validate_file_name(&name)?;
        let folder = self.downloads_dir().join(folder);
        let dest = folder.join(&name);
        let key = dest.to_string_lossy().into_owned();
        let store = self.engine.store();
        if dest.exists() || part_path(&dest).exists() || store.dest_taken(&key)? {
            return Err(Error::Exists(dest));
        }
        std::fs::create_dir_all(&folder)?;
        let id = store.insert_job(url, &name, &key, connections)?;
        self.spawn(id, url.to_string(), key, connections);
        self.get(id)
    }

    pub fn get(&self, id: i64) -> Result<Job, Error> {
        let (job, dest) = self.row(id)?;
        Ok(self.with_live(job, &dest))
    }

    pub fn list(&self) -> Result<Vec<Job>, Error> {
        let rows = self.engine.store().jobs(None)?;
        Ok(rows
            .into_iter()
            .map(|(j, dest)| self.with_live(j, &dest))
            .collect())
    }

    /// Stop a running download. Data already written is kept for `resume`. When the server
    /// does not allow that, the download goes on, unless `discard` allows to delete the data.
    /// A download that finishes meanwhile is returned as done.
    pub async fn pause(&self, id: i64, discard: bool) -> Result<Job, Error> {
        self.row(id)?;
        let job = {
            let mut live = self.live.lock().unwrap();
            let progress = live.get(&id).and_then(|l| l.progress.as_ref());
            if !discard && progress.is_some_and(|p| !p.resumable && p.downloaded > 0) {
                return Err(Error::CannotResume(id));
            }
            live.remove(&id)
        };
        let Some(job) = job else {
            return Err(Error::Invalid("download is not running".into()));
        };
        let _ = job.stop.send(());
        let _ = job.task.await;
        if self.row(id)?.0.status == JobStatus::Running {
            self.engine
                .store()
                .set_job_status(id, JobStatus::Paused, None, None)?;
        }
        self.get(id)
    }

    /// Continue a paused or failed download.
    pub fn resume(self: &Arc<Self>, id: i64) -> Result<Job, Error> {
        let (job, dest) = self.row(id)?;
        if !self.engine.store().restart_job(id)? {
            return Err(Error::Invalid(
                "only paused or failed downloads can be resumed".into(),
            ));
        }
        self.spawn(id, job.url, dest, job.connections);
        self.get(id)
    }

    /// Remove a download from the list. Unfinished data is always deleted; a finished
    /// file is deleted only when `delete_file` is true.
    pub async fn remove(&self, id: i64, delete_file: bool) -> Result<(), Error> {
        let (job, dest) = self.row(id)?;
        let task = self.live.lock().unwrap().remove(&id).map(|l| l.task);
        if let Some(task) = task {
            task.abort();
            let _ = task.await;
        }
        if job.status != JobStatus::Done {
            self.engine.discard_partial(Path::new(&dest)).await?;
        } else if delete_file {
            match tokio::fs::remove_file(&dest).await {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                _ => {}
            }
        }
        self.engine.store().delete_job(id)?;
        Ok(())
    }

    fn row(&self, id: i64) -> Result<(Job, String), Error> {
        self.engine
            .store()
            .jobs(Some(id))?
            .pop()
            .ok_or(Error::NotFound(id))
    }

    fn with_live(&self, mut job: Job, dest: &str) -> Job {
        job.folder = self.folder_of(Path::new(dest));
        if let Some(l) = self.live.lock().unwrap().get(&job.id) {
            job.error = l.waiting.clone();
            if let Some(p) = &l.progress {
                job.downloaded = p.downloaded;
                job.total = p.total;
                job.speed = l.speed;
                job.active_connections = p.connections;
                job.segments = p.segments.clone();
            }
        }
        job
    }

    /// Parent of `dest` relative to the downloads directory, or its full path when the
    /// downloads directory has been moved since.
    fn folder_of(&self, dest: &Path) -> String {
        let parent = dest.parent().unwrap_or(dest);
        parent
            .strip_prefix(self.downloads_dir())
            .unwrap_or(parent)
            .to_string_lossy()
            .replace(std::path::MAIN_SEPARATOR, "/")
    }

    fn record(&self, id: i64, p: Progress) {
        let mut live = self.live.lock().unwrap();
        let Some(l) = live.get_mut(&id) else { return };
        match l.sample {
            Some((t, bytes)) if t.elapsed() >= Duration::from_secs(1) => {
                let measured =
                    (p.downloaded.saturating_sub(bytes) as f64 / t.elapsed().as_secs_f64()) as u64;
                // Data is counted in 512 KiB writes, so single samples jump at low speeds.
                l.speed = if l.speed == 0 {
                    measured
                } else {
                    (l.speed + measured) / 2
                };
                l.sample = Some((Instant::now(), p.downloaded));
            }
            Some(_) => {}
            None => l.sample = Some((Instant::now(), p.downloaded)),
        }
        l.waiting = None;
        l.progress = Some(p);
    }

    /// Show why the download makes no progress. Its saved state is shown meanwhile.
    fn record_waiting(&self, id: i64, reason: String) {
        if let Some(l) = self.live.lock().unwrap().get_mut(&id) {
            l.waiting = Some(reason);
            l.progress = None;
            l.speed = 0;
            l.sample = None;
        }
    }

    /// Download until it is complete, fails or is stopped. A server that is busy or out of reach
    /// is not a failure: it can come back, and the network can start later than this process.
    async fn fetch(
        &self,
        id: i64,
        url: &str,
        dest: &Path,
        connections: usize,
        mut stopped: oneshot::Receiver<()>,
    ) -> Result<u64, Error> {
        if let Some(size) = self.engine.finished(dest)? {
            return Ok(size);
        }
        loop {
            // A dropped sender (remove) also stops the download.
            let stop = async {
                let _ = (&mut stopped).await;
            };
            let on_progress = |p| self.record(id, p);
            match self
                .engine
                .download_until(url, dest, connections, on_progress, stop)
                .await
            {
                Err(e) if e.is_outage() => self.record_waiting(id, e.to_string()),
                result => return result,
            }
            tokio::select! {
                () = tokio::time::sleep(OUTAGE_RETRY) => {}
                _ = &mut stopped => return Err(Error::Cancelled),
            }
        }
    }

    fn spawn(self: &Arc<Self>, id: i64, url: String, dest: String, connections: usize) {
        // Hold the lock until the entry exists, so the task cannot finish before it is registered.
        let mut live = self.live.lock().unwrap();
        let me = self.clone();
        let (stop, stopped) = oneshot::channel::<()>();
        let task = tokio::spawn(async move {
            let result = me
                .fetch(id, &url, Path::new(&dest), connections, stopped)
                .await;
            let mut live = me.live.lock().unwrap();
            // Entry gone: pause or remove took over this job. Only a complete file still counts.
            if live.remove(&id).is_none() && result.is_err() {
                return;
            }
            let saved = match &result {
                Ok(n) => me
                    .engine
                    .store()
                    .set_job_status(id, JobStatus::Done, None, Some(*n)),
                Err(e) => me.engine.store().set_job_status(
                    id,
                    JobStatus::Failed,
                    Some(&e.to_string()),
                    None,
                ),
            };
            drop(live);
            if let Err(e) = saved {
                eprintln!("rustle: cannot save status of download {id}: {e}");
            }
        });
        live.insert(
            id,
            Live {
                task,
                stop,
                waiting: None,
                progress: None,
                speed: 0,
                sample: None,
            },
        );
    }
}

fn validate_connections(n: usize) -> Result<(), Error> {
    if !(1..=MAX_CONNECTIONS).contains(&n) {
        return Err(Error::Invalid(format!(
            "connections must be between 1 and {MAX_CONNECTIONS}"
        )));
    }
    Ok(())
}

/// Empty, or `/`-separated plain names, so the folder stays inside the downloads directory.
fn validate_folder(folder: &str) -> Result<(), Error> {
    if !folder.is_empty() && folder.split('/').any(|c| validate_file_name(c).is_err()) {
        return Err(Error::Invalid(format!("invalid folder '{folder}'")));
    }
    Ok(())
}

/// A plain file name: no directories, no `..`, no control characters.
fn validate_file_name(name: &str) -> Result<(), Error> {
    let bad = name.is_empty()
        || name == "."
        || name == ".."
        // 255 bytes with `.part`.
        || name.len() > 250
        || name.ends_with(".part")
        || name
            .chars()
            .any(|c| c == '/' || c == '\\' || c.is_control())
        // Rejects Windows drive prefixes such as `C:x`, which would leave the downloads directory.
        || !matches!(Path::new(name).components().next(), Some(Component::Normal(_)));
    if bad {
        return Err(Error::Invalid(format!("invalid file name '{name}'")));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::EngineConfig;
    use crate::test_server::{Config, Server, verify_file};

    #[test]
    fn file_names() {
        for ok in ["a.iso", "my file (1).zip", ".hidden"] {
            assert!(validate_file_name(ok).is_ok(), "{ok}");
        }
        for bad in ["", ".", "..", "../x", "a/b", "a\\b", "x\n", "f.part"] {
            assert!(validate_file_name(bad).is_err(), "{bad:?}");
        }
        // Disks allow 255 bytes, and the download needs 5 of them for `.part`.
        assert!(validate_file_name(&"a".repeat(250)).is_ok());
        assert!(validate_file_name(&"a".repeat(251)).is_err());
    }

    #[test]
    fn folders() {
        for ok in ["", "iso", "video/2026/my clips"] {
            assert!(validate_folder(ok).is_ok(), "{ok}");
        }
        for bad in ["/etc", "../x", "a/../../b", "a//b", "a/", "a\\..\\b", "."] {
            assert!(validate_folder(bad).is_err(), "{bad:?}");
        }
    }
    fn manager(name: &str) -> (Arc<Manager>, PathBuf) {
        let d = std::env::temp_dir().join(format!("rustle-unit-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let client = crate::http_client().no_proxy();
        let engine = Engine::new(client, &d.join("state.db"), EngineConfig::default()).unwrap();
        (Manager::new(engine, &d.join("dl")).unwrap(), d)
    }

    /// The download, as soon as it is as `wanted`. A fixed wait is not enough: Windows, for
    /// example, needs 2 s to report that a connection was refused.
    async fn wait_until(m: &Manager, id: i64, wanted: impl Fn(&Job) -> bool) -> Job {
        for _ in 0..400 {
            let job = m.get(id).unwrap();
            if wanted(&job) {
                return job;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("nothing happened in 20 s: {:?}", m.get(id));
    }

    #[tokio::test]
    async fn a_download_waits_for_the_network() {
        // A free port: nothing answers on it until the server starts.
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .and_then(|l| l.local_addr())
            .unwrap()
            .port();
        let (m, d) = manager("offline");
        let url = format!("http://127.0.0.1:{port}/f.bin");
        let id = m.add(&url, None, None, None).unwrap().id;
        let job = wait_until(&m, id, |j| j.error.is_some()).await;
        assert_eq!(job.status, JobStatus::Running, "{:?}", job.error);
        assert!(job.error.unwrap().contains("refused"));

        // It can be paused while it waits.
        assert_eq!(m.pause(id, false).await.unwrap().status, JobStatus::Paused);
        m.resume(id).unwrap();

        let _server = Server::start(Config::new(1 << 20), port);
        let job = wait_until(&m, id, |j| j.status == JobStatus::Done).await;
        assert_eq!(job.error, None);
        verify_file(&d.join("dl/f.bin"), 1 << 20);
    }
    #[tokio::test]
    async fn a_download_waits_for_a_busy_server() {
        let mut cfg = Config::new(1 << 20);
        cfg.busy = true;
        let s = Server::start(cfg, 0);
        let (m, d) = manager("busy");
        let id = m.add(&s.url("f.bin"), None, None, None).unwrap().id;
        let job = wait_until(&m, id, |j| j.error.is_some()).await;
        assert_eq!(job.status, JobStatus::Running, "{:?}", job.error);
        assert!(job.error.unwrap().contains("503"));

        s.set_busy(false);
        wait_until(&m, id, |j| j.status == JobStatus::Done).await;
        verify_file(&d.join("dl/f.bin"), 1 << 20);
    }

    /// Trying again would download the same bytes for ever.
    #[tokio::test]
    async fn an_answer_that_always_breaks_off_is_a_failure() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/f.bin", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for mut sock in listener.incoming().flatten() {
                let _ = sock.read(&mut [0; 1024]);
                let _ = sock.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\nshort");
            }
        });
        let (m, _) = manager("cut");
        let id = m.add(&url, None, None, None).unwrap().id;
        wait_until(&m, id, |j| j.status == JobStatus::Failed).await;
    }

    #[tokio::test]
    async fn links_left_by_older_versions_are_removed() {
        let (m, d) = manager("orphans");
        let probe = crate::Probe {
            total: None,
            ranges: false,
            etag: None,
            last_modified: None,
        };
        m.engine
            .store()
            .create("http://x/?token=1", "/gone", &probe)
            .unwrap();
        drop(m);
        let db = d.join("state.db");
        let engine = Engine::new(crate::http_client(), &db, EngineConfig::default()).unwrap();
        let m = Manager::new(engine, &d).unwrap();
        assert!(m.engine.list().unwrap().is_empty());
    }
}
