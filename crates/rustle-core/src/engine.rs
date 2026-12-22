//! Parallel segmented downloads with dynamic splitting, retries and resume.

use std::collections::HashMap;
use std::io::SeekFrom;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use reqwest::header::{CONTENT_RANGE, ETAG, HeaderMap, LAST_MODIFIED, RANGE};
use reqwest::{Client, StatusCode};
use tokio::io::{AsyncSeekExt, AsyncWriteExt};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use crate::limit::RateLimiter;
use crate::store::{Record, Store};
use crate::{DEFAULT_PER_HOST, Error, MAX_CONNECTIONS, Progress, Range, part_path};

/// Ranges smaller than twice this are never split.
const MIN_SPLIT: u64 = 256 * 1024;
/// Data is written and counted in batches of this size.
const WRITE_BATCH: usize = 512 * 1024;
const RETRIES: u32 = 5;
const RETRY_BASE: Duration = Duration::from_millis(if cfg!(test) { 10 } else { 500 });
const TICK: Duration = Duration::from_millis(250);
/// Range state is saved every `SAVE_EVERY` ticks (1 s).
const SAVE_EVERY: u32 = 4;

/// What the server told us about the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Probe {
    pub total: Option<u64>,
    /// Server honours `Range` requests and reported the total size.
    pub ranges: bool,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
}

impl Probe {
    /// Safe to resume later: ranged, sized, and with a validator to detect a changed file.
    pub fn resumable(&self) -> bool {
        self.ranges && self.total.is_some() && (self.etag.is_some() || self.last_modified.is_some())
    }

    fn same_file(&self, other: &Probe) -> bool {
        self.total == other.total
            && self.etag == other.etag
            && self.last_modified == other.last_modified
    }
}

/// Ask the server for byte 0 only, to learn size, range support and validators.
pub(crate) async fn probe(client: &Client, url: &str) -> Result<Probe, Error> {
    let resp = client.get(url).header(RANGE, "bytes=0-0").send().await?;
    let h = resp.headers();
    let etag = header_str(h, ETAG);
    let last_modified = header_str(h, LAST_MODIFIED);
    match resp.status() {
        StatusCode::PARTIAL_CONTENT => {
            let total = header_str(h, CONTENT_RANGE)
                .as_deref()
                .and_then(parse_content_range)
                .and_then(|(_, _, t)| t);
            Ok(Probe {
                total,
                ranges: total.is_some(),
                etag,
                last_modified,
            })
        }
        s if s.is_success() => Ok(Probe {
            total: resp.content_length(),
            ranges: false,
            etag,
            last_modified,
        }),
        s => Err(Error::Status(s)),
    }
}

fn header_str(h: &HeaderMap, name: reqwest::header::HeaderName) -> Option<String> {
    h.get(name)?.to_str().ok().map(str::to_string)
}

/// Parse `bytes <start>-<end>/<total|*>` into (start, end inclusive, total).
fn parse_content_range(v: &str) -> Option<(u64, u64, Option<u64>)> {
    let (range, total) = v.strip_prefix("bytes ")?.split_once('/')?;
    let (start, end) = range.split_once('-')?;
    let total = if total == "*" {
        None
    } else {
        Some(total.parse().ok()?)
    };
    Some((start.parse().ok()?, end.parse().ok()?, total))
}

/// A byte range `[start, end)` of the file; bytes before `pos` are on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Segment {
    pub start: u64,
    pub end: u64,
    pub pos: u64,
    /// A connection is working on this range (runtime only, not stored).
    claimed: bool,
}

impl Segment {
    pub fn new(start: u64, end: u64) -> Self {
        Self::resumed(start, end, start)
    }

    pub(crate) fn resumed(start: u64, end: u64, pos: u64) -> Self {
        Segment {
            start,
            end,
            pos,
            claimed: false,
        }
    }

    pub fn remaining(&self) -> u64 {
        self.end.saturating_sub(self.pos)
    }
}

/// Split `total` bytes into up to `n` equal ranges of at least `MIN_SPLIT` bytes.
fn initial_segments(total: u64, n: usize) -> Vec<Segment> {
    let n = (n as u64).min(total.div_ceil(MIN_SPLIT)).max(1);
    let size = total / n;
    (0..n)
        .map(|i| {
            let end = if i == n - 1 { total } else { (i + 1) * size };
            Segment::new(i * size, end)
        })
        .collect()
}

/// Give the second half of the largest claimed range to a new range, claimed by the caller.
/// Returns the new range's index, or `None` when nothing is worth splitting.
fn split_largest(segs: &mut Vec<Segment>) -> Option<usize> {
    let i = (0..segs.len())
        .filter(|&i| segs[i].claimed && segs[i].remaining() >= 2 * MIN_SPLIT)
        .max_by_key(|&i| segs[i].remaining())?;
    let s = &mut segs[i];
    let mid = s.pos + s.remaining() / 2;
    let end = s.end;
    s.end = mid;
    segs.push(Segment {
        start: mid,
        end,
        pos: mid,
        claimed: true,
    });
    Some(segs.len() - 1)
}

/// Give an empty file its final size, so that every connection can write at its own place.
async fn set_size(file: &tokio::fs::File, total: u64) -> std::io::Result<()> {
    // On Windows this takes the space on the disk, and fails when there is not enough.
    file.set_len(total).await?;
    #[cfg(windows)]
    {
        // But Windows also fills everything before a write with zeros, so the connection at the
        // end would make it write most of the file twice. It does not do that in a sparse file.
        file.set_len(0).await?;
        make_sparse(file);
        file.set_len(total).await?;
    }
    Ok(())
}

/// Memory cards and USB sticks often have no sparse files (FAT, exFAT). Downloads work there
/// too, only slower, so an error is not reported.
#[cfg(windows)]
fn make_sparse(file: &tokio::fs::File) {
    use std::ffi::c_void;
    use std::os::windows::io::AsRawHandle;
    use std::ptr::{null, null_mut};
    const FSCTL_SET_SPARSE: u32 = 0x0009_00C4;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn DeviceIoControl(
            device: *mut c_void,
            code: u32,
            input: *const c_void,
            input_size: u32,
            output: *mut c_void,
            output_size: u32,
            returned: *mut u32,
            overlapped: *mut c_void,
        ) -> i32;
    }
    let mut returned = 0;
    // SAFETY: the handle is open while `file` is borrowed. This code needs no input and gives no
    // output, and `returned` outlives the call.
    unsafe {
        DeviceIoControl(
            file.as_raw_handle(),
            FSCTL_SET_SPARSE,
            null(),
            0,
            null_mut(),
            0,
            &mut returned,
            null_mut(),
        );
    }
}

/// Global engine settings.
#[derive(Debug, Clone, Copy)]
pub struct EngineConfig {
    /// Maximum connections to one host across all downloads.
    pub per_host: usize,
    /// Speed limit across all downloads, in bytes per second.
    pub limit: Option<u64>,
}

impl Default for EngineConfig {
    fn default() -> Self {
        EngineConfig {
            per_host: DEFAULT_PER_HOST,
            limit: None,
        }
    }
}

pub struct Engine {
    client: Client,
    store: Store,
    per_host: usize,
    hosts: Mutex<HashMap<String, Arc<Semaphore>>>,
    limit: Arc<RateLimiter>,
}

impl Engine {
    /// `client` should have connect and read timeouts set, or a stalled server can hang a connection forever.
    /// The engine forces HTTP/1.1: over HTTP/2 all ranges would share one TCP connection.
    pub fn new(
        client: reqwest::ClientBuilder,
        db_path: &Path,
        config: EngineConfig,
    ) -> Result<Self, Error> {
        if config.per_host == 0 {
            return Err(Error::Invalid(
                "per-host connection limit must be at least 1".into(),
            ));
        }
        if config.limit == Some(0) {
            return Err(Error::Invalid("speed limit must be above 0".into()));
        }
        if let Some(dir) = db_path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        Ok(Engine {
            client: client.http1_only().build()?,
            store: Store::open(db_path)?,
            per_host: config.per_host,
            hosts: Mutex::new(HashMap::new()),
            limit: Arc::new(RateLimiter::new(config.limit)),
        })
    }

    /// All downloads in the state database, oldest first.
    pub fn list(&self) -> Result<Vec<Record>, Error> {
        Ok(self.store.list()?)
    }

    /// Change the speed limit across all downloads, including running ones.
    pub fn set_limit(&self, bytes_per_sec: Option<u64>) -> Result<(), Error> {
        if bytes_per_sec == Some(0) {
            return Err(Error::Invalid("speed limit must be above 0".into()));
        }
        self.limit.set(bytes_per_sec);
        Ok(())
    }

    pub(crate) fn store(&self) -> &Store {
        &self.store
    }

    /// Probe `url` with the engine's HTTP client.
    pub async fn probe(&self, url: &str) -> Result<Probe, Error> {
        probe(&self.client, url).await
    }

    /// Delete the partial file and resume state of an unfinished download to `dest`.
    /// A `.part` file without a record is not Rustle's and is left alone.
    pub async fn discard_partial(&self, dest: &Path) -> Result<(), Error> {
        let dest = std::path::absolute(dest)?;
        if let Some(s) = self.store.load_active(&dest.to_string_lossy())? {
            self.discard(s.id, &part_path(&dest)).await?;
        }
        Ok(())
    }

    /// Size of `dest` when an earlier run completed it, but stopped before saving that.
    pub(crate) fn finished(&self, dest: &Path) -> Result<Option<u64>, Error> {
        if !dest.exists() || part_path(dest).exists() {
            return Ok(None);
        }
        let size = std::fs::metadata(dest)?.len();
        let ours = self.store.has_download(&dest.to_string_lossy(), size)?;
        Ok(ours.then_some(size))
    }

    fn host_slots(&self, url: &str) -> Result<Arc<Semaphore>, Error> {
        let u =
            reqwest::Url::parse(url).map_err(|e| Error::Invalid(format!("invalid URL: {e}")))?;
        let key = format!(
            "{}:{}",
            u.host_str().unwrap_or(""),
            u.port_or_known_default().unwrap_or(0)
        );
        let mut hosts = self.hosts.lock().unwrap();
        Ok(hosts
            .entry(key)
            .or_insert_with(|| Arc::new(Semaphore::new(self.per_host)))
            .clone())
    }

    /// Download `url` to `dest`, resuming a previous attempt if one is stored.
    /// Uses up to `connections` parallel connections, 1 to `MAX_CONNECTIONS`.
    /// Returns the file size. `on_progress` runs about 4 times per second.
    pub async fn download(
        &self,
        url: &str,
        dest: &Path,
        connections: usize,
        on_progress: impl FnMut(Progress),
    ) -> Result<u64, Error> {
        self.download_until(url, dest, connections, on_progress, std::future::pending())
            .await
    }

    /// Like `download`, but stops with `Error::Cancelled` when `stop` completes.
    /// Progress is saved first, so a later download of the same file resumes.
    pub async fn download_until(
        &self,
        url: &str,
        dest: &Path,
        connections: usize,
        mut on_progress: impl FnMut(Progress),
        stop: impl std::future::Future<Output = ()>,
    ) -> Result<u64, Error> {
        if !(1..=MAX_CONNECTIONS).contains(&connections) {
            return Err(Error::Invalid(format!(
                "connections must be between 1 and {MAX_CONNECTIONS}"
            )));
        }
        let dest = std::path::absolute(dest)?;
        if dest.exists() {
            return Err(Error::Exists(dest));
        }
        let key = dest.to_string_lossy().into_owned();
        let part = part_path(&dest);
        let host = self.host_slots(url)?;
        tokio::pin!(stop);
        let probe = tokio::select! {
            () = &mut stop => return Err(Error::Cancelled),
            probe = probe(&self.client, url) => probe?,
        };

        let saved = self.store.load_active(&key)?;
        let (id, segments) = match saved {
            Some(s) if part.exists() && s.probe.resumable() && !s.segments.is_empty() => {
                if !s.probe.same_file(&probe) {
                    self.discard(s.id, &part).await?;
                    return Err(Error::FileChanged);
                }
                (s.id, s.segments)
            }
            // Our own partial file that cannot be resumed: start over.
            Some(_) => self.start(url, &key, &part, &probe, connections).await?,
            None if part.exists() => return Err(Error::UnknownPart(part)),
            None => self.start(url, &key, &part, &probe, connections).await?,
        };

        let workers = if probe.ranges {
            connections.min(self.per_host)
        } else {
            1
        };
        let job = Arc::new(Job {
            client: self.client.clone(),
            url: url.to_string(),
            part: part.clone(),
            probe,
            segs: Mutex::new(segments),
            limit: self.limit.clone(),
            workers: AtomicUsize::new(workers),
            active: AtomicUsize::new(0),
        });
        let mut set = JoinSet::new();
        for _ in 0..workers {
            set.spawn(worker(job.clone(), host.clone()));
        }

        let resumable = job.probe.resumable();
        let mut tick = tokio::time::interval(TICK);
        let mut ticks = 0u32;
        let result = loop {
            tokio::select! {
                () = &mut stop => break Err(Error::Cancelled),
                r = set.join_next() => match r {
                    None => break Ok(()),
                    Some(Ok(Ok(()))) => {}
                    Some(Ok(Err(e))) => break Err(e),
                    Some(Err(e)) => std::panic::resume_unwind(e.into_panic()),
                },
                _ = tick.tick() => {
                    on_progress(job.progress());
                    ticks += 1;
                    if resumable && ticks.is_multiple_of(SAVE_EVERY)
                        && let Err(e) = self.checkpoint(id, &job).await {
                        break Err(e);
                    }
                }
            }
        };
        set.abort_all();
        while set.join_next().await.is_some() {}

        if let Err(e) = result.and_then(|()| job.verify_complete()) {
            if resumable && !matches!(e, Error::FileChanged | Error::RangeIgnored) {
                self.checkpoint(id, &job).await?;
            } else {
                self.discard(id, &part).await?;
            }
            return Err(e);
        }

        tokio::fs::OpenOptions::new()
            .write(true)
            .open(&part)
            .await?
            .sync_all()
            .await?;
        tokio::fs::rename(&part, &dest).await?;
        self.store.finish(id)?;
        let p = job.progress();
        let downloaded = p.downloaded;
        on_progress(p);
        Ok(downloaded)
    }

    async fn start(
        &self,
        url: &str,
        key: &str,
        part: &Path,
        probe: &Probe,
        connections: usize,
    ) -> Result<(i64, Vec<Segment>), Error> {
        // Record first: if we are interrupted before the ranges are saved, the next attempt
        // finds a record without ranges and starts over instead of rejecting an unknown .part.
        let id = self.store.create(url, key, probe)?;
        let file = tokio::fs::File::create(part).await?;
        let segments = match (probe.ranges, probe.total) {
            (true, Some(total)) => {
                set_size(&file, total).await?;
                initial_segments(total, connections)
            }
            (_, total) => vec![Segment::new(0, total.unwrap_or(u64::MAX))],
        };
        let snapshot: Vec<_> = segments.iter().map(|s| (s.start, s.end, s.pos)).collect();
        self.store.save_segments(id, &snapshot)?;
        Ok((id, segments))
    }

    /// Flush written data to disk, then store range positions. Order matters:
    /// positions are read before the flush, so every stored position is durable.
    async fn checkpoint(&self, id: i64, job: &Job) -> Result<(), Error> {
        let snapshot: Vec<_> = job
            .segs
            .lock()
            .unwrap()
            .iter()
            .map(|s| (s.start, s.end, s.pos.min(s.end)))
            .collect();
        tokio::fs::OpenOptions::new()
            .write(true)
            .open(&job.part)
            .await?
            .sync_data()
            .await?;
        self.store.save_segments(id, &snapshot)?;
        Ok(())
    }

    async fn discard(&self, id: i64, part: &Path) -> Result<(), Error> {
        match tokio::fs::remove_file(part).await {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
        self.store.delete(id)?;
        Ok(())
    }
}

/// Shared state of one running download.
struct Job {
    client: Client,
    url: String,
    part: PathBuf,
    probe: Probe,
    segs: Mutex<Vec<Segment>>,
    limit: Arc<RateLimiter>,
    /// Connections that have not ended. Changed only while `segs` is locked.
    workers: AtomicUsize,
    /// Connections transferring data right now.
    active: AtomicUsize,
}

impl Job {
    fn progress(&self) -> Progress {
        let segs = self.segs.lock().unwrap();
        let mut segments: Vec<_> = segs
            .iter()
            .map(|s| Range {
                start: s.start,
                end: s.end,
                pos: s.pos.min(s.end),
            })
            .collect();
        drop(segs);
        segments.sort_by_key(|r| r.start);
        Progress {
            downloaded: segments.iter().map(|r| r.pos - r.start).sum(),
            segments,
            total: self.probe.total,
            resumable: self.probe.resumable(),
            connections: self.active.load(Ordering::Relaxed),
        }
    }

    /// Claim an unstarted range, or split the largest running one.
    /// `None` when there is nothing left for this connection, which then ends.
    fn claim(&self) -> Option<usize> {
        let mut segs = self.segs.lock().unwrap();
        if let Some(i) = segs.iter().position(|s| !s.claimed && s.remaining() > 0) {
            segs[i].claimed = true;
            return Some(i);
        }
        let split = if self.probe.ranges {
            split_largest(&mut segs)
        } else {
            None
        };
        if split.is_none() {
            self.workers.fetch_sub(1, Ordering::Relaxed);
        }
        split
    }

    /// Leave range `i` to the other connections. False when this is the last one.
    fn hand_back(&self, i: usize) -> bool {
        let mut segs = self.segs.lock().unwrap();
        if self.workers.load(Ordering::Relaxed) == 1 {
            return false;
        }
        self.workers.fetch_sub(1, Ordering::Relaxed);
        segs[i].claimed = false;
        true
    }

    fn verify_complete(&self) -> Result<(), Error> {
        let segs = self.segs.lock().unwrap();
        let got: u64 = segs.iter().map(|s| s.pos.min(s.end) - s.start).sum();
        let covered: u64 = segs.iter().map(|s| s.end - s.start).sum();
        match self.probe.total {
            Some(expected) if got != expected || covered != expected => {
                Err(Error::Incomplete { expected, got })
            }
            _ => Ok(()),
        }
    }

    /// Fetch range `i` to completion, retrying transient failures with exponential backoff.
    async fn fetch_segment(&self, i: usize, file: &mut tokio::fs::File) -> Result<(), Error> {
        let mut attempt = 0;
        loop {
            let before = self.segs.lock().unwrap()[i].pos;
            match self.fetch_once(i, file).await {
                Ok(()) => return Ok(()),
                Err(e) if retryable(&e) && attempt < RETRIES => {
                    if self.segs.lock().unwrap()[i].pos > before {
                        attempt = 0;
                    }
                    tokio::time::sleep(RETRY_BASE * 2u32.pow(attempt)).await;
                    attempt += 1;
                }
                Err(e) => return Err(e),
            }
        }
    }

    async fn fetch_once(&self, i: usize, file: &mut tokio::fs::File) -> Result<(), Error> {
        if !self.probe.ranges {
            // Without range support a retry starts from the beginning.
            file.set_len(0).await?;
        }
        let (mut pos, end) = {
            let mut segs = self.segs.lock().unwrap();
            if !self.probe.ranges {
                segs[i].pos = segs[i].start;
            }
            (segs[i].pos, segs[i].end)
        };
        if pos >= end {
            return Ok(());
        }
        let mut req = self.client.get(&self.url);
        if self.probe.ranges {
            req = req.header(RANGE, format!("bytes={pos}-{}", end - 1));
        }
        let mut resp = req.send().await?;
        self.check_response(&resp, pos)?;
        file.seek(SeekFrom::Start(pos)).await?;

        self.active.fetch_add(1, Ordering::Relaxed);
        let _active = ActiveGuard(&self.active);
        let mut buf = Vec::with_capacity(WRITE_BATCH);
        loop {
            let chunk = resp.chunk().await?;
            let end = self.segs.lock().unwrap()[i].end;
            if let Some(c) = &chunk {
                self.limit.take(c.len()).await;
                let take = (c.len() as u64).min(end.saturating_sub(pos + buf.len() as u64));
                buf.extend_from_slice(&c[..take as usize]);
            }
            let reached_end = pos + buf.len() as u64 >= end;
            if buf.len() >= WRITE_BATCH || reached_end || chunk.is_none() {
                file.write_all(&buf).await?;
                // Wait for the write to finish so a checkpoint never stores unwritten data.
                file.flush().await?;
                pos += buf.len() as u64;
                buf.clear();
                self.segs.lock().unwrap()[i].pos = pos;
            }
            if reached_end {
                return Ok(());
            }
            if chunk.is_none() {
                break;
            }
        }
        // Body ended before the range did.
        if self.probe.ranges || self.probe.total.is_some() {
            return Err(Error::Incomplete {
                expected: end,
                got: pos,
            });
        }
        // Unknown size: the end of the body is the end of the file.
        self.segs.lock().unwrap()[i].end = pos;
        Ok(())
    }

    fn check_response(&self, resp: &reqwest::Response, pos: u64) -> Result<(), Error> {
        let status = resp.status();
        if !self.probe.ranges {
            return if status.is_success() {
                Ok(())
            } else {
                Err(Error::Status(status))
            };
        }
        match status {
            StatusCode::PARTIAL_CONTENT => {}
            StatusCode::OK => return Err(Error::RangeIgnored),
            s => return Err(Error::Status(s)),
        }
        let h = resp.headers();
        let range = header_str(h, CONTENT_RANGE)
            .as_deref()
            .and_then(parse_content_range);
        let changed = match range {
            Some((start, _, total)) => start != pos || total != self.probe.total,
            None => true,
        } || differs(&self.probe.etag, header_str(h, ETAG))
            || differs(&self.probe.last_modified, header_str(h, LAST_MODIFIED));
        if changed {
            return Err(Error::FileChanged);
        }
        Ok(())
    }
}

/// A validator we stored differs from the one the server sent now.
fn differs(stored: &Option<String>, now: Option<String>) -> bool {
    matches!((stored, now), (Some(a), Some(b)) if *a != b)
}

fn retryable(e: &Error) -> bool {
    match e {
        Error::Http(_) | Error::Incomplete { .. } => true,
        Error::Status(s) => {
            s.is_server_error()
                || *s == StatusCode::REQUEST_TIMEOUT
                || *s == StatusCode::TOO_MANY_REQUESTS
        }
        _ => false,
    }
}

struct ActiveGuard<'a>(&'a AtomicUsize);

impl Drop for ActiveGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// One connection: takes ranges until none are left.
async fn worker(job: Arc<Job>, host: Arc<Semaphore>) -> Result<(), Error> {
    let _slot = host
        .acquire_owned()
        .await
        .expect("host semaphore is never closed");
    let mut file = tokio::fs::OpenOptions::new()
        .write(true)
        .open(&job.part)
        .await?;
    while let Some(i) = job.claim() {
        if let Err(e) = job.fetch_segment(i, &mut file).await {
            // Some servers allow only a few connections. The others go on without this one.
            // shortcut: it is not started again, do that when files stay slow after a busy time.
            if retryable(&e) && job.hand_back(i) {
                return Ok(());
            }
            return Err(e);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_server::{Config, Server, verify_file};

    #[test]
    fn content_range_parsing() {
        assert_eq!(
            parse_content_range("bytes 0-0/1234"),
            Some((0, 0, Some(1234)))
        );
        assert_eq!(parse_content_range("bytes 5-9/*"), Some((5, 9, None)));
        assert_eq!(parse_content_range("bytes x-0/1"), None);
        assert_eq!(parse_content_range("0-0/1"), None);
    }

    #[test]
    fn initial_segments_cover_file() {
        let segs = initial_segments(10 * MIN_SPLIT + 3, 8);
        assert_eq!(segs.len(), 8);
        assert_eq!(segs[0].start, 0);
        assert_eq!(segs.last().unwrap().end, 10 * MIN_SPLIT + 3);
        assert!(segs.windows(2).all(|w| w[0].end == w[1].start));
        // Small files get fewer ranges.
        assert_eq!(initial_segments(MIN_SPLIT, 8).len(), 1);
        assert_eq!(initial_segments(0, 8).len(), 1);
    }

    #[test]
    fn split_takes_half_of_largest_claimed() {
        let mut segs = vec![
            Segment {
                start: 0,
                end: 10 * MIN_SPLIT,
                pos: 0,
                claimed: true,
            },
            Segment {
                start: 10 * MIN_SPLIT,
                end: 30 * MIN_SPLIT,
                pos: 12 * MIN_SPLIT,
                claimed: true,
            },
        ];
        let i = split_largest(&mut segs).unwrap();
        assert_eq!(segs[1].end, 21 * MIN_SPLIT);
        assert_eq!(
            segs[i],
            Segment {
                start: 21 * MIN_SPLIT,
                end: 30 * MIN_SPLIT,
                pos: 21 * MIN_SPLIT,
                claimed: true
            }
        );
    }

    #[test]
    fn split_skips_small_ranges() {
        let mut segs = vec![Segment {
            start: 0,
            end: 2 * MIN_SPLIT - 1,
            pos: 0,
            claimed: true,
        }];
        assert_eq!(split_largest(&mut segs), None);
    }
    fn engine(name: &str) -> (Engine, PathBuf) {
        let d = std::env::temp_dir().join(format!("rustle-engine-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let client = crate::http_client().no_proxy();
        let e = Engine::new(client, &d.join("state.db"), EngineConfig::default()).unwrap();
        (e, d.join("f.bin"))
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_does_not_fill_the_file_with_zeros() {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_SPARSE_FILE: u32 = 0x200;
        let (_, dest) = engine("sparse");
        let file = tokio::fs::File::create(&dest).await.unwrap();
        set_size(&file, 1 << 20).await.unwrap();
        let meta = std::fs::metadata(&dest).unwrap();
        assert_eq!(meta.len(), 1 << 20);
        assert_ne!(meta.file_attributes() & FILE_ATTRIBUTE_SPARSE_FILE, 0);
    }

    #[tokio::test]
    async fn a_busy_server_gets_fewer_connections() {
        const SIZE: u64 = 8 << 20;
        let mut cfg = Config::new(SIZE);
        // 2 connections need about 1 s, and the others give up after 0.3 s.
        cfg.rate = SIZE / 2;
        cfg.max_bodies = Some(2);
        let s = Server::start(cfg, 0);
        let (e, dest) = engine("busy");
        e.download(&s.url("f.bin"), &dest, 8, |_| {}).await.unwrap();
        verify_file(&dest, SIZE);
    }

    #[tokio::test]
    async fn a_server_that_is_always_busy_is_an_error() {
        let mut cfg = Config::new(8 << 20);
        cfg.max_bodies = Some(0);
        let s = Server::start(cfg, 0);
        let (e, dest) = engine("full");
        let r = e.download(&s.url("f.bin"), &dest, 8, |_| {}).await;
        assert!(matches!(r, Err(Error::Status(s)) if s == 503), "{r:?}");
    }

    /// Without a size, only the end of the answer tells where the file ends.
    #[tokio::test]
    async fn a_retry_from_the_start_leaves_no_old_data() {
        use std::io::{BufRead, BufReader, Write};
        const HEAD: &str =
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/export", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            // The link check, a long answer that breaks off, and a shorter complete one.
            let answers = [("x", 1, true), ("A", 2 << 20, false), ("B", 1 << 20, true)];
            for (byte, size, complete) in answers {
                let (mut sock, _) = listener.accept().unwrap();
                let request = BufReader::new(sock.try_clone().unwrap());
                request.lines().find(|l| l.as_ref().unwrap().is_empty());
                let end = if complete { "\r\n0\r\n\r\n" } else { "" };
                let body = byte.repeat(size);
                let _ = write!(sock, "{HEAD}{size:x}\r\n{body}{end}");
            }
        });
        let (e, dest) = engine("export");
        e.download(&url, &dest, 8, |_| {}).await.unwrap();
        let file = std::fs::read_to_string(&dest).unwrap();
        assert_eq!(file.len(), 1 << 20);
        assert!(!file.contains('A'));
    }
}
