//! SQLite state: one row per download plus its byte ranges, so downloads resume after a restart.

use std::path::Path;
use std::sync::Mutex;

use rusqlite::{Connection, OptionalExtension, params};

use crate::engine::{Probe, Segment};
use crate::manager::{Job, JobStatus, Settings};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Active,
    Done,
}

impl Status {
    fn as_str(self) -> &'static str {
        match self {
            Status::Active => "active",
            Status::Done => "done",
        }
    }
}

/// A download as stored in the state database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub id: i64,
    pub url: String,
    pub dest: String,
    pub total: Option<u64>,
    pub status: Status,
    /// Bytes saved so far, from the last stored range snapshot.
    pub downloaded: u64,
}

pub(crate) struct Store(Mutex<Connection>);

pub(crate) struct Saved {
    pub id: i64,
    pub probe: Probe,
    pub segments: Vec<Segment>,
}

impl Store {
    pub fn open(path: &Path) -> rusqlite::Result<Self> {
        let c = Connection::open(path)?;
        c.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA foreign_keys=ON;
             CREATE TABLE IF NOT EXISTS downloads (
                 id INTEGER PRIMARY KEY,
                 url TEXT NOT NULL,
                 dest TEXT NOT NULL UNIQUE,
                 total INTEGER,
                 etag TEXT,
                 last_modified TEXT,
                 ranges INTEGER NOT NULL,
                 status TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS segments (
                 download_id INTEGER NOT NULL REFERENCES downloads(id) ON DELETE CASCADE,
                 start INTEGER NOT NULL,
                 end INTEGER NOT NULL,
                 pos INTEGER NOT NULL
             );
             CREATE INDEX IF NOT EXISTS segments_download ON segments(download_id);
             CREATE TABLE IF NOT EXISTS jobs (
                 id INTEGER PRIMARY KEY,
                 url TEXT NOT NULL,
                 file_name TEXT NOT NULL,
                 dest TEXT NOT NULL UNIQUE,
                 connections INTEGER NOT NULL,
                 status TEXT NOT NULL,
                 error TEXT,
                 total INTEGER,
                 created_at INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS download_settings (
                 id INTEGER PRIMARY KEY CHECK (id = 1),
                 connections INTEGER NOT NULL,
                 folder TEXT NOT NULL,
                 speed_limit INTEGER
             );",
        )?;
        Ok(Store(Mutex::new(c)))
    }

    /// Active download stored for `dest`, if any.
    pub fn load_active(&self, dest: &str) -> rusqlite::Result<Option<Saved>> {
        let c = self.0.lock().unwrap();
        let row = c
            .query_row(
                "SELECT id, total, etag, last_modified, ranges FROM downloads WHERE dest = ?1 AND status = 'active'",
                [dest],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        Probe {
                            total: r.get::<_, Option<i64>>(1)?.map(|v| v as u64),
                            etag: r.get(2)?,
                            last_modified: r.get(3)?,
                            ranges: r.get(4)?,
                        },
                    ))
                },
            )
            .optional()?;
        let Some((id, probe)) = row else {
            return Ok(None);
        };
        let mut stmt = c.prepare(
            "SELECT start, end, pos FROM segments WHERE download_id = ?1 ORDER BY start",
        )?;
        let segments = stmt
            .query_map([id], |r| {
                Ok(Segment::resumed(
                    r.get::<_, i64>(0)? as u64,
                    r.get::<_, i64>(1)? as u64,
                    r.get::<_, i64>(2)? as u64,
                ))
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(Some(Saved {
            id,
            probe,
            segments,
        }))
    }

    /// Whether a file of `size` bytes at `dest` can come from a download stored here.
    pub fn has_download(&self, dest: &str, size: u64) -> rusqlite::Result<bool> {
        self.0.lock().unwrap().query_row(
            "SELECT EXISTS(SELECT 1 FROM downloads WHERE dest = ?1 AND COALESCE(total, ?2) = ?2)",
            params![dest, size as i64],
            |r| r.get(0),
        )
    }

    /// Replace any row for `dest` with a new active download. Returns its id.
    pub fn create(&self, url: &str, dest: &str, p: &Probe) -> rusqlite::Result<i64> {
        let c = self.0.lock().unwrap();
        c.execute("DELETE FROM downloads WHERE dest = ?1", [dest])?;
        c.execute(
            "INSERT INTO downloads (url, dest, total, etag, last_modified, ranges, status)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'active')",
            params![
                url,
                dest,
                p.total.map(|v| v as i64),
                p.etag,
                p.last_modified,
                p.ranges
            ],
        )?;
        Ok(c.last_insert_rowid())
    }

    /// Runs every second, so it does not wait for the disk. A power cut can cost the last
    /// positions, and the download then continues from older ones. All other changes do wait.
    pub fn save_segments(&self, id: i64, segs: &[(u64, u64, u64)]) -> rusqlite::Result<()> {
        let mut c = self.0.lock().unwrap();
        c.pragma_update(None, "synchronous", "NORMAL")?;
        let result = Self::replace_segments(&mut c, id, segs);
        c.pragma_update(None, "synchronous", "FULL")?;
        result
    }

    fn replace_segments(
        c: &mut Connection,
        id: i64,
        segs: &[(u64, u64, u64)],
    ) -> rusqlite::Result<()> {
        let tx = c.transaction()?;
        tx.execute("DELETE FROM segments WHERE download_id = ?1", [id])?;
        {
            let mut ins = tx.prepare(
                "INSERT INTO segments (download_id, start, end, pos) VALUES (?1, ?2, ?3, ?4)",
            )?;
            for &(s, e, p) in segs {
                ins.execute(params![id, s as i64, e as i64, p as i64])?;
            }
        }
        tx.commit()
    }

    pub fn finish(&self, id: i64) -> rusqlite::Result<()> {
        let c = self.0.lock().unwrap();
        c.execute("DELETE FROM segments WHERE download_id = ?1", [id])?;
        c.execute(
            "UPDATE downloads SET status = ?1 WHERE id = ?2",
            params![Status::Done.as_str(), id],
        )?;
        Ok(())
    }

    pub fn delete(&self, id: i64) -> rusqlite::Result<()> {
        self.0
            .lock()
            .unwrap()
            .execute("DELETE FROM downloads WHERE id = ?1", [id])?;
        Ok(())
    }

    pub fn list(&self) -> rusqlite::Result<Vec<Record>> {
        let c = self.0.lock().unwrap();
        let mut stmt = c.prepare(
            "SELECT d.id, d.url, d.dest, d.total, d.status,
                    COALESCE((SELECT SUM(MIN(s.pos, s.end) - s.start) FROM segments s WHERE s.download_id = d.id), 0)
             FROM downloads d ORDER BY d.id",
        )?;
        stmt.query_map([], |r| {
            let status = match r.get::<_, String>(4)?.as_str() {
                "done" => Status::Done,
                _ => Status::Active,
            };
            let total = r.get::<_, Option<i64>>(3)?.map(|v| v as u64);
            Ok(Record {
                id: r.get(0)?,
                url: r.get(1)?,
                dest: r.get(2)?,
                total,
                downloaded: if status == Status::Done {
                    total.unwrap_or(0)
                } else {
                    r.get::<_, i64>(5)? as u64
                },
                status,
            })
        })?
        .collect()
    }
}

/// Queue of downloads managed by `Manager`, kept apart from the engine's resume state.
impl Store {
    pub fn insert_job(
        &self,
        url: &str,
        file_name: &str,
        dest: &str,
        connections: usize,
    ) -> rusqlite::Result<i64> {
        let c = self.0.lock().unwrap();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64);
        c.execute(
            "INSERT INTO jobs (url, file_name, dest, connections, status, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                url,
                file_name,
                dest,
                connections as i64,
                JobStatus::Running.as_str(),
                now
            ],
        )?;
        Ok(c.last_insert_rowid())
    }

    pub fn dest_taken(&self, dest: &str) -> rusqlite::Result<bool> {
        let c = self.0.lock().unwrap();
        c.query_row(
            "SELECT EXISTS(SELECT 1 FROM jobs WHERE dest = ?1)",
            [dest],
            |r| r.get(0),
        )
    }

    pub fn set_job_status(
        &self,
        id: i64,
        status: JobStatus,
        error: Option<&str>,
        total: Option<u64>,
    ) -> rusqlite::Result<()> {
        let c = self.0.lock().unwrap();
        c.execute(
            "UPDATE jobs SET status = ?1, error = ?2, total = COALESCE(?3, total) WHERE id = ?4",
            params![status.as_str(), error, total.map(|t| t as i64), id],
        )?;
        Ok(())
    }

    /// Mark a paused or failed job as running. Returns false for any other job, so of two
    /// calls at the same time only one starts the download.
    pub fn restart_job(&self, id: i64) -> rusqlite::Result<bool> {
        let changed = self.0.lock().unwrap().execute(
            "UPDATE jobs SET status = 'running', error = NULL
             WHERE id = ?1 AND status IN ('paused', 'failed')",
            [id],
        )?;
        Ok(changed == 1)
    }

    /// Delete a job and what is stored for its file.
    pub fn delete_job(&self, id: i64) -> rusqlite::Result<()> {
        let mut c = self.0.lock().unwrap();
        let tx = c.transaction()?;
        tx.execute(
            "DELETE FROM downloads WHERE dest = (SELECT dest FROM jobs WHERE id = ?1)",
            [id],
        )?;
        tx.execute("DELETE FROM jobs WHERE id = ?1", [id])?;
        tx.commit()
    }

    /// Versions before 0.0.4 kept the link of a deleted download. Remove those.
    pub fn delete_leftovers(&self) -> rusqlite::Result<()> {
        self.0.lock().unwrap().execute(
            "DELETE FROM downloads WHERE dest NOT IN (SELECT dest FROM jobs)",
            [],
        )?;
        Ok(())
    }

    /// Stored settings, or `None` when the user never changed them.
    pub fn settings(&self) -> rusqlite::Result<Option<Settings>> {
        let c = self.0.lock().unwrap();
        c.query_row(
            "SELECT connections, folder, speed_limit FROM download_settings",
            [],
            |r| {
                Ok(Settings {
                    connections: r.get::<_, i64>(0)? as usize,
                    folder: r.get(1)?,
                    speed_limit: r.get::<_, Option<i64>>(2)?.map(|l| l as u64),
                })
            },
        )
        .optional()
    }

    pub fn save_settings(&self, s: &Settings) -> rusqlite::Result<()> {
        let c = self.0.lock().unwrap();
        c.execute(
            "INSERT OR REPLACE INTO download_settings (id, connections, folder, speed_limit)
             VALUES (1, ?1, ?2, ?3)",
            params![
                s.connections as i64,
                s.folder,
                s.speed_limit.map(|l| l as i64)
            ],
        )?;
        Ok(())
    }

    /// Jobs with stored progress; the live fields and `folder` are left empty.
    /// Also returns each job's destination path.
    pub fn jobs(&self, id: Option<i64>) -> rusqlite::Result<Vec<(Job, String)>> {
        let c = self.0.lock().unwrap();
        let mut stmt = c.prepare(
            "SELECT j.id, j.url, j.file_name, j.status, j.error, j.connections,
                    COALESCE(j.total, d.total), j.created_at, j.dest,
                    COALESCE((SELECT SUM(MIN(s.pos, s.end) - s.start) FROM segments s WHERE s.download_id = d.id), 0)
             FROM jobs j LEFT JOIN downloads d ON d.dest = j.dest AND d.status = 'active'
             WHERE ?1 IS NULL OR j.id = ?1
             ORDER BY j.id",
        )?;
        stmt.query_map([id], |r| {
            let status = JobStatus::parse(&r.get::<_, String>(3)?);
            let total = r.get::<_, Option<i64>>(6)?.map(|t| t as u64);
            let saved = r.get::<_, i64>(9)? as u64;
            Ok((
                Job {
                    id: r.get(0)?,
                    url: r.get(1)?,
                    file_name: r.get(2)?,
                    folder: String::new(),
                    status,
                    error: r.get(4)?,
                    connections: r.get::<_, i64>(5)? as usize,
                    total,
                    downloaded: if status == JobStatus::Done {
                        total.unwrap_or(saved)
                    } else {
                        saved
                    },
                    speed: 0,
                    active_connections: 0,
                    segments: Vec::new(),
                    created_at: r.get(7)?,
                },
                r.get(8)?,
            ))
        })?
        .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> Store {
        Store::open(Path::new(":memory:")).unwrap()
    }

    #[test]
    fn ranges_are_found_without_reading_all_of_them() {
        let s = store();
        let plan: String =
            s.0.lock()
                .unwrap()
                .query_row(
                    "EXPLAIN QUERY PLAN SELECT pos FROM segments WHERE download_id = 1",
                    [],
                    |r| r.get(3),
                )
                .unwrap();
        assert!(plan.contains("USING INDEX"), "{plan}");
    }

    #[test]
    fn only_positions_skip_the_wait_for_the_disk() {
        const FULL: i64 = 2;
        let s = store();
        // No download has this id, so saving fails. The setting must come back all the same.
        assert!(s.save_segments(1, &[(0, 1, 0)]).is_err());
        let c = s.0.lock().unwrap();
        let mode: i64 = c.query_row("PRAGMA synchronous", [], |r| r.get(0)).unwrap();
        assert_eq!(mode, FULL);
    }

    #[test]
    fn a_job_is_restarted_once() {
        let s = store();
        let id = s.insert_job("u", "f", "/f", 8).unwrap();
        assert!(!s.restart_job(id).unwrap(), "it is running already");
        s.set_job_status(id, JobStatus::Paused, None, None).unwrap();
        assert!(s.restart_job(id).unwrap());
        assert!(!s.restart_job(id).unwrap(), "restarted twice");
    }
}
