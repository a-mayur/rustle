//! Turns the list of downloads into what the window shows. No window code in here.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};

use rustle_core::{Job, JobStatus, Range};

use crate::format;

const COLORS: i32 = 8;
/// Two samples a second for one minute.
const HISTORY: usize = 120;

/// One connection's range with its speed and a color from 1 to 8.
#[derive(Debug, Clone, PartialEq)]
pub struct Tracked {
    pub range: Range,
    pub speed: u64,
    pub color: i32,
}

#[derive(Default)]
struct Seen {
    /// Position, speed and color by range start. A range keeps its start when it is split.
    ranges: HashMap<u64, (u64, f64, i32)>,
    colors_used: i32,
}

/// Everything that is remembered from one update to the next.
#[derive(Default)]
pub struct Tracker {
    seen: HashMap<i64, Seen>,
    status: Option<HashMap<i64, JobStatus>>,
    history: VecDeque<u64>,
}

impl Tracker {
    /// Speed and color of each range, from comparing it with the previous update.
    pub fn segments(&mut self, jobs: &[Job], seconds: f64) -> HashMap<i64, Vec<Tracked>> {
        let mut result = HashMap::new();
        let mut next = HashMap::new();
        for job in jobs.iter().filter(|j| !j.segments.is_empty()) {
            let old = self.seen.remove(&job.id).unwrap_or_default();
            let mut new = Seen {
                ranges: HashMap::new(),
                colors_used: old.colors_used,
            };
            let tracked = job.segments.iter().map(|&range| {
                let (speed, color) = match old.ranges.get(&range.start) {
                    Some(&(pos, speed, color)) => {
                        let measured = range.pos.saturating_sub(pos) as f64 / seconds;
                        // Data is counted in 512 KiB writes, so single samples jump.
                        let smooth = if speed == 0.0 {
                            measured
                        } else {
                            speed * 0.75 + measured * 0.25
                        };
                        (smooth, color)
                    }
                    None => {
                        new.colors_used += 1;
                        (0.0, (new.colors_used - 1) % COLORS + 1)
                    }
                };
                new.ranges.insert(range.start, (range.pos, speed, color));
                Tracked {
                    range,
                    speed: speed as u64,
                    color,
                }
            });
            result.insert(job.id, tracked.collect());
            next.insert(job.id, new);
        }
        self.seen = next;
        result
    }

    /// Downloads that finished or failed since the previous call. The first call only
    /// remembers, so old downloads are not announced at start.
    pub fn ended<'a>(&mut self, jobs: &'a [Job]) -> Vec<&'a Job> {
        let now = jobs.iter().map(|j| (j.id, j.status)).collect();
        let Some(before) = self.status.replace(now) else {
            return Vec::new();
        };
        jobs.iter()
            .filter(|j| matches!(j.status, JobStatus::Done | JobStatus::Failed))
            .filter(|j| before.get(&j.id) != Some(&j.status))
            .collect()
    }

    pub fn record_speed(&mut self, bytes_per_sec: u64) {
        self.history.push_back(bytes_per_sec);
        if self.history.len() > HISTORY {
            self.history.pop_front();
        }
    }

    pub fn peak(&self) -> u64 {
        self.history.iter().copied().max().unwrap_or(0)
    }

    /// The speed chart as SVG path commands in a 119 x 40 box, newest sample at the right:
    /// the line, and the area under it.
    pub fn chart(&self) -> (String, String) {
        let peak = self.peak().max(1) as f64;
        let empty = HISTORY - self.history.len();
        let y = |v: u64| 39.0 - v as f64 / peak * 37.0;
        let mut line = String::from("M 0 39");
        if empty > 1 {
            line += &format!(" L {} 39", empty - 1);
        }
        for (i, &v) in self.history.iter().enumerate() {
            line += &format!(" L {} {:.2}", empty + i, y(v));
        }
        let area = format!("{line} L 119 40 L 0 40 Z");
        (line, area)
    }
}

/// Whether a download passes the sidebar filter and the search text.
pub fn matches(job: &Job, filter: &str, query: &str) -> bool {
    let wanted = match job.status {
        JobStatus::Running => "running",
        JobStatus::Paused => "paused",
        JobStatus::Failed => "failed",
        JobStatus::Done => "done",
    };
    (filter == "all" || filter == wanted)
        && job
            .file_name
            .to_lowercase()
            .contains(&query.trim().to_lowercase())
}

/// Time until every running download is finished.
pub fn time_left(jobs: &[Job]) -> String {
    let running = jobs.iter().filter(|j| j.status == JobStatus::Running);
    let all: Option<Vec<u64>> = running.map(format::eta).collect();
    match all.and_then(|v| v.into_iter().max()) {
        Some(s) => format::duration(s),
        None => format::UNKNOWN.into(),
    }
}

/// The folder a download is saved in, as the operating system writes it.
pub fn folder(root: &Path, job: &Job) -> PathBuf {
    if job.folder.is_empty() {
        return root.to_path_buf();
    }
    // `join` keeps an absolute folder, which a download has after the root was changed.
    root.join(job.folder.replace('/', std::path::MAIN_SEPARATOR_STR))
}

/// "2.5" MB/s as bytes per second; `None` when the field is empty.
pub fn parse_limit(text: &str) -> Result<Option<u64>, String> {
    let text = text.trim().replace(',', ".");
    if text.is_empty() {
        return Ok(None);
    }
    match text.parse::<f64>() {
        Ok(mb) if mb.is_finite() && mb >= 0.001 => Ok(Some((mb * 1e6).round() as u64)),
        _ => Err("The speed limit must be a number of MB/s, or empty for no limit.".into()),
    }
}

pub fn parse_connections(text: &str) -> Result<usize, String> {
    let max = rustle_core::MAX_CONNECTIONS;
    match text.trim().parse() {
        Ok(n) if (1..=max).contains(&n) => Ok(n),
        _ => Err(format!("Connections must be a number from 1 to {max}.")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::job;
    use JobStatus::*;

    fn ranges(list: &[(u64, u64, u64)]) -> Vec<Job> {
        let mut j = job(Running, 0, Some(200), 0);
        j.segments = list
            .iter()
            .map(|&(start, end, pos)| Range { start, end, pos })
            .collect();
        vec![j]
    }

    #[test]
    fn segment_speed_and_color_survive_a_split() {
        let mut t = Tracker::default();
        t.segments(&ranges(&[(0, 100, 0), (100, 200, 100)]), 1.0);
        let split = ranges(&[(0, 50, 20), (50, 100, 50), (100, 200, 140)]);
        let s = &t.segments(&split, 2.0)[&1];
        let got: Vec<_> = s.iter().map(|x| (x.speed, x.color)).collect();
        assert_eq!(got, [(10, 1), (0, 3), (20, 2)]);
    }

    #[test]
    fn a_download_is_announced_once() {
        let mut t = Tracker::default();
        let running = [job(Running, 0, None, 0)];
        let done = [job(Done, 0, None, 0)];
        assert!(t.ended(&done).is_empty(), "announced at start");
        assert!(t.ended(&running).is_empty());
        assert_eq!(t.ended(&done).len(), 1);
        assert!(t.ended(&done).is_empty());
    }

    #[test]
    fn chart_fills_from_the_right() {
        let mut t = Tracker::default();
        t.record_speed(5);
        t.record_speed(10);
        let (line, _) = t.chart();
        assert_eq!(line, "M 0 39 L 117 39 L 118 20.50 L 119 2.00");
        for _ in 0..200 {
            t.record_speed(1);
        }
        assert_eq!(t.peak(), 1, "old samples are kept");
    }

    #[test]
    fn filter_and_search() {
        let j = job(Paused, 0, None, 0);
        assert!(matches(&j, "all", " A.I"));
        assert!(matches(&j, "paused", ""));
        assert!(!matches(&j, "running", ""));
        assert!(!matches(&j, "all", "zip"));
    }

    #[test]
    fn time_left_needs_every_download() {
        let known = job(Running, 0, Some(100), 10);
        assert_eq!(time_left(&[known.clone(), job(Done, 1, None, 0)]), "10 s");
        assert_eq!(time_left(&[known, job(Running, 0, None, 10)]), "—");
        assert_eq!(time_left(&[]), "—");
    }

    #[test]
    fn numbers_typed_by_the_user() {
        assert_eq!(parse_limit(" "), Ok(None));
        assert_eq!(parse_limit("2,5"), Ok(Some(2_500_000)));
        for bad in ["0", "-1", "x", "inf", "NaN"] {
            assert!(parse_limit(bad).is_err(), "{bad}");
        }
        assert_eq!(parse_connections("8"), Ok(8));
        for bad in ["", "0", "33", "2.5"] {
            assert!(parse_connections(bad).is_err(), "{bad}");
        }
    }
}
