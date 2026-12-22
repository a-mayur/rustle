//! `rustle-server`: headless Rustle for Docker, Unraid and other servers.

mod web;

use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use rustle_api::{AppState, Auth};
use rustle_core::{Engine, EngineConfig, Manager};

const USAGE: &str = "usage:
  rustle-server               run the server
  rustle-server passwd        read a new password from stdin, set it and sign out all sessions
  rustle-server healthcheck   exit 0 when the server answers on /api/health

environment:
  RUSTLE_PASSWORD   password for the first start (ignored once a password is stored)
  RUSTLE_CONFIG     state directory (default /config)
  RUSTLE_DOWNLOADS  download directory (default /downloads)
  RUSTLE_PORT       HTTP port (default 8760)
  RUSTLE_BIND       listen address (default 0.0.0.0)
  PUID, PGID        user and group ids to run as when started as root
  UMASK             file creation mask, octal (e.g. 022)";

struct Config {
    config_dir: PathBuf,
    downloads_dir: PathBuf,
    port: u16,
    bind: String,
}

fn env_or(key: &str, default: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| default.to_string())
}

fn load_config() -> Result<Config, String> {
    let port = env_or("RUSTLE_PORT", "8760");
    Ok(Config {
        config_dir: env_or("RUSTLE_CONFIG", "/config").into(),
        downloads_dir: env_or("RUSTLE_DOWNLOADS", "/downloads").into(),
        port: port
            .parse()
            .map_err(|_| format!("RUSTLE_PORT '{port}' is not a port number"))?,
        bind: env_or("RUSTLE_BIND", "0.0.0.0"),
    })
}

#[cfg(unix)]
fn parse_id(key: &str) -> Result<Option<u32>, String> {
    match std::env::var(key) {
        Err(_) => Ok(None),
        Ok(v) => v
            .parse()
            .map(Some)
            .map_err(|_| format!("{key} '{v}' is not a number")),
    }
}

/// Apply UMASK, and switch to PUID/PGID when started as root.
/// Must run before any thread is started, so every thread gets the new ids.
#[cfg(unix)]
fn drop_privileges() -> Result<(), String> {
    if let Ok(m) = std::env::var("UMASK") {
        let mask = u32::from_str_radix(&m, 8).map_err(|_| format!("UMASK '{m}' is not octal"))?;
        // SAFETY: umask only changes this process's file creation mask.
        unsafe { libc::umask(mask as libc::mode_t) };
    }
    let (uid, gid) = match (parse_id("PUID")?, parse_id("PGID")?) {
        (None, None) => return Ok(()),
        (Some(u), Some(g)) => (u, g),
        _ => return Err("set both PUID and PGID, or neither".into()),
    };
    // SAFETY: plain libc calls with no pointers except the null group list.
    let current = unsafe { libc::getuid() };
    if current != 0 {
        return if current == uid {
            Ok(())
        } else {
            Err(format!(
                "running as uid {current}, cannot switch to PUID {uid}; start as root or remove PUID/PGID"
            ))
        };
    }
    let check = |r: libc::c_int, what: &str| {
        if r == 0 {
            Ok(())
        } else {
            Err(format!(
                "{what} failed: {}",
                std::io::Error::last_os_error()
            ))
        }
    };
    // SAFETY: drop supplementary groups, then group, then user; order matters.
    unsafe {
        check(libc::setgroups(0, std::ptr::null()), "setgroups")?;
        check(libc::setgid(gid), "setgid")?;
        check(libc::setuid(uid), "setuid")?;
    }
    Ok(())
}

#[cfg(not(unix))]
fn drop_privileges() -> Result<(), String> {
    Ok(())
}

/// Fail early with a clear message instead of failing on the first download.
fn check_writable(dir: &Path, what: &str) -> Result<(), String> {
    std::fs::create_dir_all(dir)
        .map_err(|e| format!("cannot create {what} directory {}: {e}", dir.display()))?;
    let probe = dir.join(".rustle-write-test");
    std::fs::write(&probe, b"")
        .and_then(|()| std::fs::remove_file(&probe))
        .map_err(|e| {
            format!(
                "{what} directory {} is not writable: {e}. Check its owner matches PUID/PGID.",
                dir.display()
            )
        })
}

fn open_auth(cfg: &Config) -> Result<Auth, String> {
    Auth::open(&cfg.config_dir.join("rustle.db"))
        .map_err(|e| format!("cannot open state database: {e}"))
}

fn init_password(auth: &Auth) -> Result<(), String> {
    let stored = auth.has_password().map_err(|e| e.to_string())?;
    match (stored, std::env::var("RUSTLE_PASSWORD")) {
        (true, Ok(_)) => {
            eprintln!(
                "rustle-server: RUSTLE_PASSWORD is ignored because a password is already set. \
                 Use `rustle-server passwd` to change it, and remove RUSTLE_PASSWORD."
            );
            Ok(())
        }
        (true, Err(_)) => Ok(()),
        (false, Ok(p)) => auth
            .set_password(&p)
            .map_err(|e| format!("RUSTLE_PASSWORD: {e}")),
        (false, Err(_)) => {
            Err("no password is set: set RUSTLE_PASSWORD for the first start".into())
        }
    }
}

async fn serve(cfg: Config) -> Result<(), String> {
    check_writable(&cfg.config_dir, "config")?;
    check_writable(&cfg.downloads_dir, "downloads")?;
    let auth = open_auth(&cfg)?;
    init_password(&auth)?;
    let engine = Engine::new(
        rustle_core::http_client(),
        &cfg.config_dir.join("rustle.db"),
        EngineConfig::default(),
    )
    .map_err(|e| e.to_string())?;
    let manager = Manager::new(engine, &cfg.downloads_dir).map_err(|e| e.to_string())?;
    let restored = manager.restore().map_err(|e| e.to_string())?;
    let state = Arc::new(AppState {
        manager,
        auth: Arc::new(auth),
    });
    let addr = format!("{}:{}", cfg.bind, cfg.port);
    let listener = tokio::net::TcpListener::bind(&addr)
        .await
        .map_err(|e| format!("cannot listen on {addr}: {e}"))?;
    eprintln!(
        "rustle-server {} listening on {addr}, resumed {restored} download(s)",
        env!("CARGO_PKG_VERSION")
    );
    tokio::select! {
        r = axum::serve(listener, rustle_api::router(state).merge(web::router())) => r.map_err(|e| e.to_string()),
        () = shutdown_signal() => {
            // Range positions are saved every second and only after the data is on disk,
            // so exiting here loses at most a second of progress.
            eprintln!("rustle-server: stopping");
            Ok(())
        }
    }
}

/// SIGTERM (docker stop) or Ctrl-C. As PID 1 in a container, SIGTERM is ignored unless handled.
async fn shutdown_signal() {
    #[cfg(unix)]
    {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("cannot install SIGTERM handler");
        tokio::select! {
            _ = term.recv() => {}
            _ = tokio::signal::ctrl_c() => {}
        }
    }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
}

fn passwd(cfg: &Config) -> Result<(), String> {
    let auth = open_auth(cfg)?;
    let mut line = String::new();
    std::io::stdin()
        .read_line(&mut line)
        .map_err(|e| e.to_string())?;
    auth.set_password(line.trim_end_matches(['\r', '\n']))?;
    eprintln!("password changed; all sessions are signed out");
    Ok(())
}

/// The server's address as seen from this machine.
fn health_url(cfg: &Config) -> String {
    let host = match cfg.bind.parse::<IpAddr>() {
        // "All interfaces" is not an address to connect to.
        Ok(ip) if ip.is_unspecified() => "127.0.0.1".to_string(),
        Ok(IpAddr::V6(ip)) => format!("[{ip}]"),
        _ => cfg.bind.clone(),
    };
    format!("http://{host}:{}/api/health", cfg.port)
}

async fn healthcheck(cfg: &Config) -> Result<(), String> {
    let url = health_url(cfg);
    let resp = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .map_err(|e| e.to_string())?
        .get(&url)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if resp.status().is_success() {
        Ok(())
    } else {
        Err(format!("{url} returned {}", resp.status()))
    }
}

fn run(cmd: Option<&str>) -> Result<(), String> {
    let cfg = load_config()?;
    if cmd != Some("healthcheck") {
        drop_privileges()?;
    }
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    match cmd {
        None => rt.block_on(serve(cfg)),
        Some("passwd") => passwd(&cfg),
        Some("healthcheck") => rt.block_on(healthcheck(&cfg)),
        Some(_) => unreachable!("checked in main"),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = match args.as_slice() {
        [] => None,
        [c] if c == "passwd" || c == "healthcheck" => Some(c.as_str()),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match run(cmd) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("rustle-server: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn health_check_asks_where_the_server_listens() {
        for (bind, host) in [
            ("0.0.0.0", "127.0.0.1"),
            ("::", "127.0.0.1"),
            ("192.168.1.5", "192.168.1.5"),
            ("::1", "[::1]"),
            ("tower.local", "tower.local"),
        ] {
            let cfg = Config {
                config_dir: "/config".into(),
                downloads_dir: "/downloads".into(),
                port: 8760,
                bind: bind.into(),
            };
            assert_eq!(health_url(&cfg), format!("http://{host}:8760/api/health"));
        }
    }
}
