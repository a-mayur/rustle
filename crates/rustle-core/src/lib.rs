//! Rustle download engine.
//!
//! A download is split into byte ranges fetched over parallel connections and
//! written into `<dest>.part` at their offsets. When a connection finishes its
//! range it takes over half of the largest remaining one, so no connection sits
//! idle. Range progress is stored in SQLite, so an interrupted download resumes
//! where it stopped. `<dest>.part` is renamed to `<dest>` only when every byte
//! has arrived, so a file under its final name is always complete.

mod engine;
mod limit;
mod manager;
mod store;

use std::fmt;
use std::path::{Path, PathBuf};

pub use engine::{Engine, EngineConfig, Options, Probe, Segment, probe, split_largest};
pub use limit::RateLimiter;
pub use manager::{Job, JobStatus, Manager, Settings};
pub use store::{Record, Status};

/// Default parallel connections per download.
pub const DEFAULT_CONNECTIONS: usize = 8;
/// Maximum parallel connections per download.
pub const MAX_CONNECTIONS: usize = 32;
/// Default maximum connections to one host across all downloads.
pub const DEFAULT_PER_HOST: usize = 16;

#[derive(Debug)]
pub enum Error {
    /// Destination file already exists. Rustle never overwrites.
    Exists(PathBuf),
    /// A `.part` file exists that Rustle has no record of.
    UnknownPart(PathBuf),
    /// Server answered with a non-success status.
    Status(reqwest::StatusCode),
    /// The remote file changed (size, ETag or Last-Modified) since the download started.
    /// The partial data was discarded.
    FileChanged,
    /// Server stopped honouring range requests in the middle of a download.
    RangeIgnored,
    /// Body ended before the advertised `Content-Length`.
    Incomplete {
        expected: u64,
        got: u64,
    },
    /// Invalid caller input, for example a connection count out of range.
    Invalid(String),
    /// No download with this id.
    NotFound(i64),
    /// Stopped on request (pause). Progress was saved.
    Cancelled,
    Http(reqwest::Error),
    Io(std::io::Error),
    Db(rusqlite::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Exists(p) => write!(f, "destination already exists: {}", p.display()),
            Error::UnknownPart(p) => write!(
                f,
                "{} exists but Rustle has no record of it; delete it or choose another name",
                p.display()
            ),
            Error::Status(s) => write!(f, "server returned HTTP {s}"),
            Error::FileChanged => write!(
                f,
                "the remote file changed since the download started; partial data was discarded, run the download again to start over"
            ),
            Error::RangeIgnored => write!(f, "server stopped honouring range requests"),
            Error::Incomplete { expected, got } => {
                write!(f, "download incomplete: got {got} of {expected} bytes")
            }
            Error::Invalid(m) => write!(f, "{m}"),
            Error::NotFound(id) => write!(f, "no download with id {id}"),
            Error::Cancelled => write!(f, "download stopped"),
            Error::Http(e) => write!(f, "HTTP error: {e}"),
            Error::Io(e) => write!(f, "I/O error: {e}"),
            Error::Db(e) => write!(f, "state database error: {e}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<reqwest::Error> for Error {
    fn from(e: reqwest::Error) -> Self {
        Error::Http(e)
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Error::Db(e)
    }
}

/// Part of a file fetched by one connection: `[start, end)`, with bytes before `pos` done.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct Range {
    pub start: u64,
    pub end: u64,
    pub pos: u64,
}

/// Progress snapshot, reported about 4 times per second.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Progress {
    pub downloaded: u64,
    /// `None` when the server sent no `Content-Length`.
    pub total: Option<u64>,
    /// Connections currently transferring data.
    pub connections: usize,
    /// Ranges of the file, in order.
    pub segments: Vec<Range>,
}

/// File name taken from the last non-empty URL path segment.
/// Returns `None` when the URL is invalid or has no usable segment.
pub fn file_name_from_url(url: &str) -> Option<String> {
    let url = reqwest::Url::parse(url).ok()?;
    let name = url.path_segments()?.rev().find(|s| !s.is_empty())?;
    (name != "." && name != "..").then(|| name.to_string())
}

/// Path of the temporary file used while downloading to `dest`.
pub fn part_path(dest: &Path) -> PathBuf {
    let mut s = dest.as_os_str().to_owned();
    s.push(".part");
    PathBuf::from(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_name_from_url_cases() {
        assert_eq!(
            file_name_from_url("https://x.org/a/b/file.iso").as_deref(),
            Some("file.iso")
        );
        assert_eq!(
            file_name_from_url("https://x.org/a/file.iso/").as_deref(),
            Some("file.iso")
        );
        assert_eq!(
            file_name_from_url("https://x.org/f.zip?token=1").as_deref(),
            Some("f.zip")
        );
        assert_eq!(file_name_from_url("https://x.org/"), None);
        assert_eq!(file_name_from_url("not a url"), None);
    }

    #[test]
    fn part_path_appends_suffix() {
        assert_eq!(
            part_path(Path::new("/d/f.iso")),
            PathBuf::from("/d/f.iso.part")
        );
    }
}
