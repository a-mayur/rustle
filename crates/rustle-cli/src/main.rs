//! `rustle` command-line client.

use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use rustle_core::{
    DEFAULT_CONNECTIONS, Engine, EngineConfig, MAX_CONNECTIONS, Options, Progress, Status,
    file_name_from_url,
};

const USAGE: &str = "usage:
  rustle get <url> [-o <file>] [-c <connections>] [--limit <rate>]
  rustle list

  -c       parallel connections, 1-32 (default 8)
  --limit  speed limit, e.g. 500K, 5M, 1.5M (bytes per second, 1K = 1000)

Run the same `rustle get` again to resume an interrupted download.
State is stored in $RUSTLE_DB, or the default data directory.";

#[derive(Debug, PartialEq)]
enum Command {
    Get {
        url: String,
        output: PathBuf,
        connections: usize,
        limit: Option<u64>,
    },
    List,
}

fn parse_args(args: &[String]) -> Result<Command, String> {
    let (cmd, rest) = args.split_first().ok_or(USAGE)?;
    match cmd.as_str() {
        "list" if rest.is_empty() => Ok(Command::List),
        "get" => parse_get(rest),
        _ => Err(USAGE.to_string()),
    }
}

fn parse_get(args: &[String]) -> Result<Command, String> {
    let (url, mut rest) = args.split_first().ok_or(USAGE)?;
    let (mut output, mut connections, mut limit) = (None, DEFAULT_CONNECTIONS, None);
    while let [flag, value, tail @ ..] = rest {
        match flag.as_str() {
            "-o" => output = Some(PathBuf::from(value)),
            "-c" => {
                connections = value
                    .parse()
                    .ok()
                    .filter(|c| (1..=MAX_CONNECTIONS).contains(c))
                    .ok_or(format!("-c must be a number from 1 to {MAX_CONNECTIONS}"))?
            }
            "--limit" => limit = Some(parse_rate(value)?),
            _ => return Err(USAGE.to_string()),
        }
        rest = tail;
    }
    if !rest.is_empty() {
        return Err(USAGE.to_string());
    }
    let output = match output {
        Some(o) => o,
        None => file_name_from_url(url)
            .map(PathBuf::from)
            .ok_or("cannot derive a file name from the URL; pass -o <file>")?,
    };
    Ok(Command::Get {
        url: url.clone(),
        output,
        connections,
        limit,
    })
}

/// "500K", "5M", "1.5G" or plain bytes per second. Decimal units.
fn parse_rate(s: &str) -> Result<u64, String> {
    let (num, mult) = match s.char_indices().last() {
        Some((i, 'K' | 'k')) => (&s[..i], 1e3),
        Some((i, 'M' | 'm')) => (&s[..i], 1e6),
        Some((i, 'G' | 'g')) => (&s[..i], 1e9),
        _ => (s, 1.0),
    };
    match num.parse::<f64>() {
        Ok(n) if n * mult >= 1.0 => Ok((n * mult) as u64),
        _ => Err(format!("invalid speed limit '{s}'; use e.g. 500K or 5M")),
    }
}

fn db_path() -> Result<PathBuf, String> {
    if let Some(p) = std::env::var_os("RUSTLE_DB") {
        return Ok(PathBuf::from(p));
    }
    let env = |k| std::env::var_os(k).map(PathBuf::from);
    let base = if cfg!(windows) {
        env("LOCALAPPDATA")
    } else if cfg!(target_os = "macos") {
        env("HOME").map(|h| h.join("Library/Application Support"))
    } else {
        env("XDG_DATA_HOME").or_else(|| env("HOME").map(|h| h.join(".local/share")))
    };
    base.map(|b| b.join("rustle").join("state.db"))
        .ok_or("cannot find a data directory; set RUSTLE_DB".to_string())
}

fn human(bytes: f64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = bytes;
    let mut i = 0;
    while v >= 1000.0 && i < UNITS.len() - 1 {
        v /= 1000.0;
        i += 1;
    }
    format!("{v:.1} {}", UNITS[i])
}

fn progress_line(p: &Progress, bytes_per_sec: f64) -> String {
    let speed = human(bytes_per_sec);
    let conns = p.connections;
    match p.total {
        Some(t) if t > 0 => format!(
            "{:5.1}%  {} / {}  {speed}/s  {conns} conn",
            p.downloaded as f64 * 100.0 / t as f64,
            human(p.downloaded as f64),
            human(t as f64)
        ),
        _ => format!("{}  {speed}/s  {conns} conn", human(p.downloaded as f64)),
    }
}

fn engine(limit: Option<u64>) -> Result<Engine, String> {
    let client = reqwest::Client::builder()
        .user_agent(concat!("rustle/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(30));
    let config = EngineConfig {
        limit,
        ..EngineConfig::default()
    };
    Engine::new(client, &db_path()?, config).map_err(|e| e.to_string())
}

async fn get(
    url: String,
    output: PathBuf,
    connections: usize,
    limit: Option<u64>,
) -> Result<(), String> {
    let engine = engine(limit)?;
    let tty = std::io::stderr().is_terminal();
    let start = Instant::now();
    let mut last = (start, None::<u64>);
    let mut stderr = std::io::stderr();
    let opts = Options {
        connections,
        limit: None,
    };
    let n = engine
        .download(&url, &output, opts, |p| {
            let (t, prev) = last;
            if tty && t.elapsed() >= Duration::from_millis(500) {
                let speed = prev.map_or(0.0, |b| {
                    p.downloaded.saturating_sub(b) as f64 / t.elapsed().as_secs_f64()
                });
                let _ = write!(stderr, "\r{}\x1b[K", progress_line(&p, speed));
                last = (Instant::now(), Some(p.downloaded));
            } else if prev.is_none() {
                last.1 = Some(p.downloaded);
            }
        })
        .await;
    if tty {
        eprint!("\r\x1b[K");
    }
    let n = n.map_err(|e| e.to_string())?;
    eprintln!(
        "saved {} ({}) in {:.1}s",
        output.display(),
        human(n as f64),
        start.elapsed().as_secs_f64()
    );
    Ok(())
}

fn list() -> Result<(), String> {
    for r in engine(None)?.list().map_err(|e| e.to_string())? {
        let state = match r.status {
            Status::Done => "done".to_string(),
            Status::Active => match r.total {
                Some(t) if t > 0 => format!("{:.1}%", r.downloaded as f64 * 100.0 / t as f64),
                _ => "partial".to_string(),
            },
        };
        let size = r.total.map_or("?".to_string(), |t| human(t as f64));
        println!(
            "{:>4}  {:>7}  {:>9}  {}  {}",
            r.id, state, size, r.dest, r.url
        );
    }
    Ok(())
}

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = match parse_args(&args) {
        Ok(c) => c,
        Err(msg) => {
            eprintln!("{msg}");
            return ExitCode::from(2);
        }
    };
    let result = match cmd {
        Command::Get {
            url,
            output,
            connections,
            limit,
        } => get(url, output, connections, limit).await,
        Command::List => list(),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn parses_get_with_defaults() {
        assert_eq!(
            parse_args(&s(&["get", "https://x.org/f.iso"])).unwrap(),
            Command::Get {
                url: "https://x.org/f.iso".into(),
                output: "f.iso".into(),
                connections: 8,
                limit: None
            }
        );
    }

    #[test]
    fn parses_get_with_flags() {
        assert_eq!(
            parse_args(&s(&[
                "get",
                "https://x.org/",
                "-c",
                "16",
                "--limit",
                "5M",
                "-o",
                "out.bin"
            ]))
            .unwrap(),
            Command::Get {
                url: "https://x.org/".into(),
                output: "out.bin".into(),
                connections: 16,
                limit: Some(5_000_000)
            }
        );
    }

    #[test]
    fn parses_list() {
        assert_eq!(parse_args(&s(&["list"])).unwrap(), Command::List);
    }

    #[test]
    fn rejects_bad_args() {
        for bad in [
            &[][..],
            &["fetch", "u"],
            &["list", "x"],
            &["get", "https://x.org/"],
            &["get", "https://x.org/f", "-x", "y"],
            &["get", "https://x.org/f", "-o"],
            &["get", "https://x.org/f", "-c", "0"],
            &["get", "https://x.org/f", "-c", "33"],
            &["get", "https://x.org/f", "--limit", "0"],
            &["get", "https://x.org/f", "--limit", "fast"],
        ] {
            assert!(parse_args(&s(bad)).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn rates() {
        assert_eq!(parse_rate("500K"), Ok(500_000));
        assert_eq!(parse_rate("1.5M"), Ok(1_500_000));
        assert_eq!(parse_rate("2g"), Ok(2_000_000_000));
        assert_eq!(parse_rate("1234"), Ok(1234));
    }

    #[test]
    fn human_units() {
        assert_eq!(human(999.0), "999.0 B");
        assert_eq!(human(1_500_000.0), "1.5 MB");
    }
}
