//! Single-user login: argon2 password hash, session cookies and API tokens, stored in SQLite.
//! Only SHA-256 hashes of session and API tokens are stored, never the tokens themselves.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use argon2::Argon2;
use argon2::password_hash::phc::PasswordHash;
use argon2::password_hash::{PasswordHasher, PasswordVerifier};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use sha2::{Digest, Sha256};

pub const MIN_PASSWORD_LEN: usize = 8;
pub const SESSION_DAYS: i64 = 30;
/// After this many failed logins within `FAILURE_WINDOW`, logins are refused until the window passes.
const MAX_FAILURES: usize = 10;
const FAILURE_WINDOW: Duration = Duration::from_secs(300);

#[derive(Debug, Clone, Serialize)]
pub struct TokenInfo {
    pub id: i64,
    pub name: String,
    pub created_at: i64,
}

#[derive(Debug)]
pub enum LoginError {
    WrongPassword,
    TooManyAttempts,
    Db(rusqlite::Error),
}

impl From<rusqlite::Error> for LoginError {
    fn from(e: rusqlite::Error) -> Self {
        LoginError::Db(e)
    }
}

pub struct Auth {
    db: Mutex<Connection>,
    failures: Mutex<VecDeque<Instant>>,
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

fn new_token() -> String {
    let mut b = [0u8; 32];
    getrandom::fill(&mut b).expect("operating system random source failed");
    hex(&b)
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn token_hash(token: &str) -> String {
    hex(&Sha256::digest(token.as_bytes()))
}

impl Auth {
    pub fn open(path: &Path) -> rusqlite::Result<Self> {
        let c = Connection::open(path)?;
        c.execute_batch(
            "PRAGMA journal_mode=WAL;
             CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS sessions (token_hash TEXT PRIMARY KEY, expires_at INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS api_tokens (
                 id INTEGER PRIMARY KEY,
                 name TEXT NOT NULL,
                 token_hash TEXT NOT NULL UNIQUE,
                 created_at INTEGER NOT NULL
             );",
        )?;
        Ok(Auth {
            db: Mutex::new(c),
            failures: Mutex::new(VecDeque::new()),
        })
    }

    pub fn has_password(&self) -> rusqlite::Result<bool> {
        Ok(self.password_hash()?.is_some())
    }

    fn password_hash(&self) -> rusqlite::Result<Option<String>> {
        self.db
            .lock()
            .unwrap()
            .query_row(
                "SELECT value FROM settings WHERE key = 'password'",
                [],
                |r| r.get(0),
            )
            .optional()
    }

    /// Set the password and sign out every session. Slow (argon2): call off the async runtime.
    pub fn set_password(&self, password: &str) -> Result<(), String> {
        if password.chars().count() < MIN_PASSWORD_LEN {
            return Err(format!(
                "password must be at least {MIN_PASSWORD_LEN} characters"
            ));
        }
        let hash = Argon2::default()
            .hash_password(password.as_bytes())
            .map_err(|e| e.to_string())?
            .to_string();
        let c = self.db.lock().unwrap();
        c.execute(
            "INSERT INTO settings (key, value) VALUES ('password', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            [hash],
        )
        .map_err(|e| e.to_string())?;
        c.execute("DELETE FROM sessions", [])
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// Slow (argon2): call off the async runtime.
    pub fn check_password(&self, password: &str) -> rusqlite::Result<bool> {
        let Some(stored) = self.password_hash()? else {
            return Ok(false);
        };
        let Ok(parsed) = PasswordHash::new(&stored) else {
            return Ok(false);
        };
        Ok(Argon2::default()
            .verify_password(password.as_bytes(), &parsed)
            .is_ok())
    }

    /// Check the password and return a new session token. Slow (argon2): call off the async runtime.
    pub fn login(&self, password: &str) -> Result<String, LoginError> {
        // Locked to the end: guesses at the same time must count one after another, and each
        // password check needs 19 MiB of memory.
        let mut failures = self.failures.lock().unwrap();
        while failures
            .front()
            .is_some_and(|t| t.elapsed() > FAILURE_WINDOW)
        {
            failures.pop_front();
        }
        if failures.len() >= MAX_FAILURES {
            return Err(LoginError::TooManyAttempts);
        }
        if !self.check_password(password)? {
            failures.push_back(Instant::now());
            return Err(LoginError::WrongPassword);
        }
        Ok(self.new_session()?)
    }

    /// Sign in without a password check and return the session token.
    pub fn new_session(&self) -> rusqlite::Result<String> {
        let token = new_token();
        let c = self.db.lock().unwrap();
        c.execute("DELETE FROM sessions WHERE expires_at < ?1", [now()])?;
        c.execute(
            "INSERT INTO sessions (token_hash, expires_at) VALUES (?1, ?2)",
            params![token_hash(&token), now() + SESSION_DAYS * 86_400],
        )?;
        Ok(token)
    }

    pub fn session_valid(&self, token: &str) -> rusqlite::Result<bool> {
        self.db.lock().unwrap().query_row(
            "SELECT EXISTS(SELECT 1 FROM sessions WHERE token_hash = ?1 AND expires_at >= ?2)",
            params![token_hash(token), now()],
            |r| r.get(0),
        )
    }

    pub fn logout(&self, token: &str) -> rusqlite::Result<()> {
        self.db.lock().unwrap().execute(
            "DELETE FROM sessions WHERE token_hash = ?1",
            [token_hash(token)],
        )?;
        Ok(())
    }

    /// Create an API token. The token is returned only here.
    pub fn create_token(&self, name: &str) -> rusqlite::Result<(TokenInfo, String)> {
        let token = new_token();
        let created_at = now();
        let c = self.db.lock().unwrap();
        c.execute(
            "INSERT INTO api_tokens (name, token_hash, created_at) VALUES (?1, ?2, ?3)",
            params![name, token_hash(&token), created_at],
        )?;
        let info = TokenInfo {
            id: c.last_insert_rowid(),
            name: name.to_string(),
            created_at,
        };
        Ok((info, token))
    }

    pub fn tokens(&self) -> rusqlite::Result<Vec<TokenInfo>> {
        let c = self.db.lock().unwrap();
        let mut stmt = c.prepare("SELECT id, name, created_at FROM api_tokens ORDER BY id")?;
        stmt.query_map([], |r| {
            Ok(TokenInfo {
                id: r.get(0)?,
                name: r.get(1)?,
                created_at: r.get(2)?,
            })
        })?
        .collect()
    }

    /// Returns false when no token has this id.
    pub fn revoke_token(&self, id: i64) -> rusqlite::Result<bool> {
        let n = self
            .db
            .lock()
            .unwrap()
            .execute("DELETE FROM api_tokens WHERE id = ?1", [id])?;
        Ok(n > 0)
    }

    pub fn token_valid(&self, token: &str) -> rusqlite::Result<bool> {
        self.db.lock().unwrap().query_row(
            "SELECT EXISTS(SELECT 1 FROM api_tokens WHERE token_hash = ?1)",
            [token_hash(token)],
            |r| r.get(0),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn auth(name: &str) -> Auth {
        let p = std::env::temp_dir().join(format!("rustle-auth-{}-{name}.db", std::process::id()));
        let _ = std::fs::remove_file(&p);
        Auth::open(&p).unwrap()
    }

    #[test]
    fn password_and_sessions() {
        let a = auth("pw");
        assert!(!a.has_password().unwrap());
        assert!(a.set_password("short").is_err());
        a.set_password("correct horse").unwrap();
        assert!(matches!(
            a.login("wrong pass"),
            Err(LoginError::WrongPassword)
        ));
        let s = a.login("correct horse").unwrap();
        assert!(a.session_valid(&s).unwrap());
        assert!(!a.session_valid("nope").unwrap());
        a.set_password("battery staple").unwrap();
        assert!(
            !a.session_valid(&s).unwrap(),
            "password change keeps old session"
        );
    }

    #[test]
    fn login_is_throttled() {
        let a = auth("throttle");
        a.set_password("correct horse").unwrap();
        for _ in 0..MAX_FAILURES {
            assert!(matches!(a.login("bad"), Err(LoginError::WrongPassword)));
        }
        assert!(matches!(
            a.login("correct horse"),
            Err(LoginError::TooManyAttempts)
        ));
    }

    #[test]
    fn guesses_at_the_same_time_are_throttled() {
        let a = auth("parallel");
        a.set_password("correct horse").unwrap();
        let guess = || matches!(a.login("bad"), Err(LoginError::WrongPassword));
        let checked = std::thread::scope(|s| {
            let guesses: Vec<_> = (0..40).map(|_| s.spawn(guess)).collect();
            guesses
                .into_iter()
                .map(|g| g.join().unwrap())
                .filter(|&c| c)
                .count()
        });
        assert_eq!(checked, MAX_FAILURES);
    }

    #[test]
    fn api_tokens() {
        let a = auth("tokens");
        let (info, t) = a.create_token("firefox").unwrap();
        assert!(a.token_valid(&t).unwrap());
        assert_eq!(a.tokens().unwrap().len(), 1);
        assert!(a.revoke_token(info.id).unwrap());
        assert!(!a.token_valid(&t).unwrap());
        assert!(!a.revoke_token(info.id).unwrap());
    }
}
