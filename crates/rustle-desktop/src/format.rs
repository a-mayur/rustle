//! Text shown in the app. Matches the web UI's `lib/format.js`.

pub use rustle_core::format_size as size;
use rustle_core::{Job, JobStatus, Probe};

pub const UNKNOWN: &str = "—";

pub fn speed(bytes_per_sec: u64) -> String {
    format!("{}/s", size(bytes_per_sec))
}

/// Seconds as "2 h 5 min", "3 min 20 s" or "12 s".
pub fn duration(s: u64) -> String {
    match s {
        0..60 => format!("{s} s"),
        60..3600 => format!("{} min {} s", s / 60, s % 60),
        3600..86400 => format!("{} h {} min", s / 3600, s % 3600 / 60),
        _ => format!("{} d {} h", s / 86400, s % 86400 / 3600),
    }
}

/// Seconds left at the current speed; `None` when unknown.
pub fn eta(job: &Job) -> Option<u64> {
    let left = job.total?.saturating_sub(job.downloaded);
    (job.speed > 0).then(|| left.div_ceil(job.speed))
}

/// Downloaded part from 0 to 1; `None` when the size is unknown.
pub fn progress(job: &Job) -> Option<f64> {
    match (job.status, job.total) {
        (JobStatus::Done, _) => Some(1.0),
        (_, None) => None,
        (_, Some(0)) => Some(0.0),
        (_, Some(total)) => Some(job.downloaded as f64 / total as f64),
    }
}

/// Short file type for the list badge.
pub fn kind(name: &str) -> String {
    match name.rsplit_once('.') {
        Some((stem, ext))
            if !stem.is_empty()
                && (1..=4).contains(&ext.len())
                && ext.bytes().all(|b| b.is_ascii_alphanumeric()) =>
        {
            ext.to_ascii_uppercase()
        }
        _ => "FILE".into(),
    }
}

/// What the server of a checked link can do.
pub fn link_note(p: &Probe) -> &'static str {
    if p.resumable() {
        "Parallel connections and resume work"
    } else if p.ranges {
        "Parallel connections, cannot resume"
    } else {
        "One connection, cannot resume"
    }
}

/// Second line of a row in the download list.
pub fn info(job: &Job) -> String {
    let total = job.total.map_or("unknown size".into(), size);
    let part = format!("{} of {total}", size(job.downloaded));
    match job.status {
        JobStatus::Done => total,
        JobStatus::Paused => format!("Paused · {part}"),
        JobStatus::Failed => format!("Failed · {}", job.error.as_deref().unwrap_or_default()),
        JobStatus::Running if job.error.is_some() => format!("{part} · Waiting for the server"),
        JobStatus::Running if job.speed == 0 && job.active_connections == 0 => {
            format!("{part} · Waiting for a connection")
        }
        JobStatus::Running => {
            let left = eta(job).map_or(String::new(), |s| format!(" · {} left", duration(s)));
            format!("{part} · {}{left}", speed(job.speed))
        }
    }
}

#[cfg(test)]
pub fn job(status: JobStatus, downloaded: u64, total: Option<u64>, speed: u64) -> Job {
    Job {
        id: 1,
        url: "https://x.org/a.iso".into(),
        file_name: "a.iso".into(),
        folder: String::new(),
        status,
        error: None,
        connections: 8,
        total,
        downloaded,
        speed,
        active_connections: 0,
        segments: Vec::new(),
        created_at: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use JobStatus::*;

    #[test]
    fn sizes_and_times() {
        assert_eq!(duration(60), "1 min 0 s");
        assert_eq!(duration(7500), "2 h 5 min");
        assert_eq!(kind("a.tar.gz"), "GZ");
        assert_eq!(kind("README"), "FILE");
        assert_eq!(kind(".hidden"), "FILE");
    }

    #[test]
    fn row_text() {
        assert_eq!(eta(&job(Running, 50, Some(100), 10)), Some(5));
        assert_eq!(eta(&job(Running, 50, None, 10)), None);
        assert_eq!(progress(&job(Running, 50, Some(200), 0)), Some(0.25));
        assert_eq!(progress(&job(Running, 50, None, 0)), None);
        assert_eq!(
            info(&job(Running, 50, Some(100), 10)),
            "50 B of 100 B · 10 B/s · 5 s left"
        );
        assert_eq!(
            info(&job(Paused, 50, None, 0)),
            "Paused · 50 B of unknown size"
        );
        assert_eq!(info(&job(Done, 100, Some(100), 0)), "100 B");
    }

    #[test]
    fn a_download_says_what_it_waits_for() {
        let mut j = job(Running, 50, Some(100), 0);
        assert_eq!(info(&j), "50 B of 100 B · Waiting for a connection");
        j.active_connections = 1;
        assert_eq!(info(&j), "50 B of 100 B · 0 B/s");
        j.error = Some("refused".into());
        assert_eq!(info(&j), "50 B of 100 B · Waiting for the server");
    }

    #[test]
    fn the_link_check_promises_only_what_the_server_can_do() {
        let mut p = Probe {
            total: Some(1),
            ranges: true,
            etag: Some("x".into()),
            last_modified: None,
        };
        assert_eq!(link_note(&p), "Parallel connections and resume work");
        p.etag = None;
        assert_eq!(link_note(&p), "Parallel connections, cannot resume");
        p.ranges = false;
        assert_eq!(link_note(&p), "One connection, cannot resume");
    }
}
