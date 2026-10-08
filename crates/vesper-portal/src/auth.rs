//! The portal's accounts, in `<home>/auth.sqlite`: users (argon2id
//! password hashes), sessions (a random token in an HttpOnly cookie; only its
//! SHA-256 is kept) and every sign-in attempt (when, who, from where, whether
//! it worked). Five wrong passwords in 15 minutes lock a name for the rest of
//! that window.

use std::path::Path;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context};
use argon2::password_hash::rand_core::{OsRng, RngCore};
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use rusqlite::{params, Connection, OptionalExtension};
use sha2::{Digest, Sha256};

/// The session cookie's name.
pub const COOKIE: &str = "vesper_session";
/// How long a sign-in lasts.
pub const SESSION_SECS: i64 = 30 * 24 * 3600;
/// Wrong passwords allowed per name in [`LOCK_SECS`].
const MAX_FAILURES: i64 = 5;
const LOCK_SECS: i64 = 15 * 60;
/// The shortest password accepted.
pub const MIN_PASSWORD: usize = 8;

const SCHEMA: &str = r#"
PRAGMA foreign_keys = ON;
CREATE TABLE IF NOT EXISTS users    (name TEXT PRIMARY KEY, hash TEXT NOT NULL, created_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS sessions (token_sha256 TEXT PRIMARY KEY,
                                     name TEXT NOT NULL REFERENCES users ON DELETE CASCADE,
                                     created_at INTEGER NOT NULL, expires_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS logins   (at INTEGER NOT NULL, name TEXT NOT NULL, ok INTEGER NOT NULL, ip TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS logins_by_name ON logins (name, at);
"#;

/// Why a sign-in failed.
#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    /// Unknown name or wrong password (never says which).
    Wrong,
    /// Too many wrong passwords lately.
    Locked,
}

/// A user, for `vesperd user list`.
pub struct User {
    pub name: String,
    pub created_at: i64,
    pub last_sign_in: Option<i64>,
}

pub struct Auth(Mutex<Connection>);

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

fn sha256(token: &str) -> String {
    Sha256::digest(token.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

fn hash(password: &str) -> anyhow::Result<String> {
    let salt = SaltString::generate(&mut OsRng);
    Ok(Argon2::default().hash_password(password.as_bytes(), &salt).map_err(|e| anyhow::anyhow!("hashing: {e}"))?.to_string())
}

fn verify(password: &str, hash: &str) -> bool {
    PasswordHash::new(hash).is_ok_and(|h| Argon2::default().verify_password(password.as_bytes(), &h).is_ok())
}

/// 1–32 of `a-z 0-9 _ . -`, starting with a letter or digit (names are
/// also folder names).
pub fn valid_name(name: &str) -> bool {
    (1..=32).contains(&name.len()) && name.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit()) && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "_.-".contains(c))
}

impl Auth {
    pub fn open(path: &Path) -> anyhow::Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let db = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        db.execute_batch(SCHEMA)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        }
        Ok(Self(Mutex::new(db)))
    }

    fn db(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn add(&self, name: &str, password: &str) -> anyhow::Result<()> {
        if !valid_name(name) {
            bail!("a name is 1–32 of a-z 0-9 _ . - (starting with a letter or digit)");
        }
        if password.chars().count() < MIN_PASSWORD {
            bail!("a password has at least {MIN_PASSWORD} characters");
        }
        let hash = hash(password)?;
        match self.db().execute("INSERT INTO users (name, hash, created_at) VALUES (?1, ?2, ?3)", params![name, hash, now()]) {
            Ok(_) => Ok(()),
            Err(rusqlite::Error::SqliteFailure(e, _)) if e.code == rusqlite::ErrorCode::ConstraintViolation => bail!("{name} already exists"),
            Err(e) => Err(e.into()),
        }
    }

    /// A new password; every session of `name` ends.
    pub fn set_password(&self, name: &str, password: &str) -> anyhow::Result<()> {
        if password.chars().count() < MIN_PASSWORD {
            bail!("a password has at least {MIN_PASSWORD} characters");
        }
        let hash = hash(password)?;
        let db = self.db();
        if db.execute("UPDATE users SET hash = ?2 WHERE name = ?1", params![name, hash])? == 0 {
            bail!("no user {name}");
        }
        db.execute("DELETE FROM sessions WHERE name = ?1", params![name])?;
        Ok(())
    }

    /// The account and its sessions (its calls and voice stay on disk).
    pub fn remove(&self, name: &str) -> anyhow::Result<()> {
        if self.db().execute("DELETE FROM users WHERE name = ?1", params![name])? == 0 {
            bail!("no user {name}");
        }
        Ok(())
    }

    pub fn list(&self) -> anyhow::Result<Vec<User>> {
        let db = self.db();
        let mut q = db.prepare("SELECT u.name, u.created_at, (SELECT MAX(at) FROM logins l WHERE l.name = u.name AND l.ok = 1) FROM users u ORDER BY u.name")?;
        let rows = q.query_map([], |r| Ok(User { name: r.get(0)?, created_at: r.get(1)?, last_sign_in: r.get(2)? }))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Check `password`; a new session token on success. Every attempt is
    /// kept, with `ip`.
    pub fn sign_in(&self, name: &str, password: &str, ip: &str) -> Result<String, Refused> {
        let name = name.trim().to_ascii_lowercase();
        let t = now();
        let db = self.db();
        let failures: i64 = db.query_row("SELECT COUNT(*) FROM logins WHERE name = ?1 AND ok = 0 AND at > ?2", params![name, t - LOCK_SECS], |r| r.get(0)).unwrap_or(0);
        if failures >= MAX_FAILURES {
            return Err(Refused::Locked);
        }
        let stored: Option<String> = db.query_row("SELECT hash FROM users WHERE name = ?1", params![name], |r| r.get(0)).optional().ok().flatten();
        // An unknown name takes as long as a wrong password.
        let ok = match &stored {
            Some(h) => verify(password, h),
            None => {
                verify(password, &dummy());
                false
            }
        };
        let _ = db.execute("INSERT INTO logins (at, name, ok, ip) VALUES (?1, ?2, ?3, ?4)", params![t, name, ok, ip]);
        if !ok {
            return Err(Refused::Wrong);
        }
        let mut raw = [0u8; 32];
        OsRng.fill_bytes(&mut raw);
        let token: String = raw.iter().map(|b| format!("{b:02x}")).collect();
        let _ = db.execute("DELETE FROM sessions WHERE expires_at <= ?1", params![t]);
        db.execute("INSERT INTO sessions (token_sha256, name, created_at, expires_at) VALUES (?1, ?2, ?3, ?4)", params![sha256(&token), name, t, t + SESSION_SECS]).map_err(|_| Refused::Wrong)?;
        Ok(token)
    }

    /// Whose session `token` is, while it lasts.
    pub fn user_of(&self, token: &str) -> Option<String> {
        self.db().query_row("SELECT name FROM sessions WHERE token_sha256 = ?1 AND expires_at > ?2", params![sha256(token), now()], |r| r.get(0)).optional().ok().flatten()
    }

    pub fn sign_out(&self, token: &str) {
        let _ = self.db().execute("DELETE FROM sessions WHERE token_sha256 = ?1", params![sha256(token)]);
    }
}

/// A hash to check unknown names against (made once).
fn dummy() -> String {
    static DUMMY: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    DUMMY.get_or_init(|| hash("not a real password").unwrap_or_default()).clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn users_sign_in_sessions_last_and_guessing_locks() {
        let path = std::env::temp_dir().join(format!("vesper-auth-{}.sqlite", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let auth = Auth::open(&path).unwrap();
        assert!(auth.add("Ann", "long enough").is_err(), "names are lower case");
        assert!(auth.add("ann", "short").is_err(), "passwords have 8+ characters");
        auth.add("ann", "correct horse").unwrap();
        assert!(auth.add("ann", "another one").is_err(), "names are unique");

        let token = auth.sign_in(" Ann ", "correct horse", "1.2.3.4").unwrap();
        assert_eq!(auth.user_of(&token).as_deref(), Some("ann"));
        assert_eq!(auth.user_of("not a token"), None);
        assert_eq!(auth.sign_in("bob", "correct horse", ""), Err(Refused::Wrong), "unknown names are just wrong");

        auth.sign_out(&token);
        assert_eq!(auth.user_of(&token), None, "signed out");

        for _ in 0..MAX_FAILURES {
            assert_eq!(auth.sign_in("ann", "wrong password", ""), Err(Refused::Wrong));
        }
        assert_eq!(auth.sign_in("ann", "correct horse", ""), Err(Refused::Locked), "even the right password waits");
        assert_eq!(auth.list().unwrap()[0].last_sign_in.is_some(), true);

        let token = {
            auth.db().execute("DELETE FROM logins", []).unwrap();
            auth.sign_in("ann", "correct horse", "").unwrap()
        };
        auth.set_password("ann", "a new password").unwrap();
        assert_eq!(auth.user_of(&token), None, "a new password ends every session");
        auth.remove("ann").unwrap();
        assert!(auth.list().unwrap().is_empty());
        let _ = std::fs::remove_file(path);
    }
}
