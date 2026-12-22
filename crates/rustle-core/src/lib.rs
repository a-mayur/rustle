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
#[cfg(test)]
#[path = "../tests/common/server.rs"]
mod test_server;

use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub use engine::{Engine, EngineConfig, Probe};
pub use manager::{Job, JobStatus, Manager, Settings};
pub use store::{Record, Status};

/// Default parallel connections per download.
pub const DEFAULT_CONNECTIONS: usize = 8;
/// Maximum parallel connections per download.
pub const MAX_CONNECTIONS: usize = 32;
/// Default maximum connections to one host across all downloads.
pub const DEFAULT_PER_HOST: usize = 32;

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
    /// Pausing this download would delete what is already downloaded.
    CannotResume(i64),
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
            Error::CannotResume(_) => write!(
                f,
                "this download cannot be resumed; pausing it deletes what is already downloaded"
            ),
            Error::Cancelled => write!(f, "download stopped"),
            Error::Http(e) => {
                // The outer error only says "error sending request". The innermost names the cause.
                let mut cause: &dyn std::error::Error = e;
                while let Some(inner) = cause.source() {
                    cause = inner;
                }
                write!(f, "HTTP error: {cause}")
            }
            Error::Io(e) => write!(f, "I/O error: {e}"),
            Error::Db(e) => write!(f, "state database error: {e}"),
        }
    }
}

impl std::error::Error for Error {}

impl Error {
    /// The server cannot be reached or is busy, so waiting can help. An answer that breaks off
    /// does not count: the same data could be downloaded again for ever.
    pub(crate) fn is_outage(&self) -> bool {
        match self {
            Error::Http(e) => {
                !e.is_builder() && !e.is_redirect() && (!e.is_decode() || e.is_timeout())
            }
            Error::Status(s) => matches!(s.as_u16(), 408 | 429 | 503),
            _ => false,
        }
    }
}

impl From<reqwest::Error> for Error {
    fn from(e: reqwest::Error) -> Self {
        // Links can hold access tokens, and errors are shown, stored and logged.
        Error::Http(e.without_url())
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
    /// The download can continue after a pause or restart instead of starting over.
    pub resumable: bool,
    /// Connections currently transferring data.
    pub connections: usize,
    /// Ranges of the file, in order.
    pub segments: Vec<Range>,
}

/// File name taken from the last non-empty URL path segment, percent-decoded.
/// Returns `None` when the URL is invalid or has no usable segment.
pub fn file_name_from_url(url: &str) -> Option<String> {
    let url = reqwest::Url::parse(url).ok()?;
    let name = url.path_segments()?.rev().find(|s| !s.is_empty())?;
    let name = percent_encoding::percent_decode_str(name)
        .decode_utf8()
        .ok()?;
    // Decoding can produce separators (`%2F`), which must not reach a path.
    let plain = name != "." && name != ".." && !name.contains(['/', '\\']);
    plain.then(|| name.into_owned())
}

/// Directory for Rustle's state on this machine: `rustle` in the user's data directory.
pub fn data_dir() -> Option<PathBuf> {
    let env = |k| std::env::var_os(k).map(PathBuf::from);
    let base = if cfg!(windows) {
        env("LOCALAPPDATA")
    } else if cfg!(target_os = "macos") {
        env("HOME").map(|h| h.join("Library/Application Support"))
    } else {
        env("XDG_DATA_HOME").or_else(|| env("HOME").map(|h| h.join(".local/share")))
    };
    base.map(|b| b.join("rustle"))
}

/// HTTP client settings shared by every Rustle program.
pub fn http_client() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .user_agent(concat!("rustle/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(30))
}

/// Bytes as a short decimal size: 1 KB = 1000 bytes.
pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = bytes as f64;
    let mut i = 0;
    while v >= 1000.0 && i < UNITS.len() - 1 {
        v /= 1000.0;
        i += 1;
    }
    if i == 0 {
        format!("{bytes} B")
    } else {
        format!("{v:.1} {}", UNITS[i])
    }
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
        assert_eq!(
            file_name_from_url("https://x.org/my%20file.iso").as_deref(),
            Some("my file.iso")
        );
        for bad in [
            "https://x.org/",
            "https://x.org/%2e%2e%2fx",
            "https://x.org/a%5Cb",
        ] {
            assert_eq!(file_name_from_url(bad), None, "{bad}");
        }
        assert_eq!(file_name_from_url("not a url"), None);
    }

    #[tokio::test]
    async fn network_errors_name_the_cause_and_hide_the_link() {
        let client = http_client().no_proxy().build().unwrap();
        let e = engine::probe(&client, "http://127.0.0.1:1/f?token=secret")
            .await
            .unwrap_err()
            .to_string();
        assert!(e.contains("refused"), "{e}");
        assert!(!e.contains("secret"), "{e}");
    }

    #[test]
    fn sizes() {
        assert_eq!(format_size(999), "999 B");
        assert_eq!(format_size(1_500_000), "1.5 MB");
    }

    #[test]
    fn part_path_appends_suffix() {
        assert_eq!(
            part_path(Path::new("/d/f.iso")),
            PathBuf::from("/d/f.iso.part")
        );
    }
}
