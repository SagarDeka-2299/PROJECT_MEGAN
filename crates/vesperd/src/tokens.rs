//! Tokens for other agents (MCP and A2A clients). A token is shown once,
//! when it is made; only its SHA-256 is kept, in `<data>/agent-tokens.json`
//! (mode 600). Each carries scopes:
//!
//! - `read`  — status, call history, transcripts, analytics, the playbook;
//! - `calls` — steer the live call (say, tell, interrupt, end, teach);
//! - `phone` — place phone calls (they cost money);
//! - `learn` — add notes, accept or revert decisions, ask for reflections.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const SCOPES: &[&str] = &["read", "calls", "phone", "learn"];
/// What every token starts with (and what the portal routes on).
pub const PREFIX: &str = "vsp_";

/// A token as kept (never the secret itself).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Token {
    pub id: String,
    pub name: String,
    /// Its first characters, to tell tokens apart.
    pub hint: String,
    pub sha256: String,
    pub scopes: Vec<String>,
    pub created_at: i64,
    pub last_used_at: Option<i64>,
}

impl Token {
    pub fn allows(&self, scope: &str) -> bool {
        self.scopes.iter().any(|s| s == scope)
    }

    /// What may be shown (everything but the hash).
    pub fn public(&self) -> serde_json::Value {
        serde_json::json!({ "id": self.id, "name": self.name, "hint": self.hint, "scopes": self.scopes, "created_at": self.created_at, "last_used_at": self.last_used_at })
    }
}

pub struct Tokens {
    path: PathBuf,
    tokens: Mutex<Vec<Token>>,
}

fn hash(secret: &str) -> String {
    Sha256::digest(secret.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

/// Compare without leaking where they differ.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// How often `last_used_at` is written for a busy token (seconds).
const TOUCH_EVERY: i64 = 60;

impl Tokens {
    pub fn open(path: &Path) -> anyhow::Result<Self> {
        let tokens = match std::fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e.into()),
        };
        Ok(Self { path: path.to_path_buf(), tokens: Mutex::new(tokens) })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Token>> {
        self.tokens.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Write atomically with owner-only permissions.
    fn save(&self, tokens: &[Token]) -> anyhow::Result<()> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(tokens)?)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
        }
        std::fs::rename(&tmp, &self.path)?;
        Ok(())
    }

    /// Make a token; the secret is returned this once.
    pub fn create(&self, name: &str, scopes: &[String]) -> anyhow::Result<(Token, String)> {
        let name = name.trim();
        anyhow::ensure!(!name.is_empty() && name.chars().count() <= 60, "a token needs a name (up to 60 characters)");
        anyhow::ensure!(!scopes.is_empty(), "a token needs at least one scope");
        for s in scopes {
            anyhow::ensure!(SCOPES.contains(&s.as_str()), "unknown scope `{s}` (one of {})", SCOPES.join(", "));
        }
        let secret = format!("{PREFIX}{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
        let token = Token {
            id: format!("t_{}", &uuid::Uuid::new_v4().simple().to_string()[..10]),
            name: name.to_string(),
            hint: format!("{}…", &secret[..PREFIX.len() + 6]),
            sha256: hash(&secret),
            scopes: scopes.to_vec(),
            created_at: chrono::Utc::now().timestamp(),
            last_used_at: None,
        };
        let mut tokens = self.lock();
        anyhow::ensure!(tokens.len() < 100, "100 tokens is the most; revoke some first");
        tokens.push(token.clone());
        self.save(&tokens)?;
        Ok((token, secret))
    }

    pub fn revoke(&self, id: &str) -> anyhow::Result<bool> {
        let mut tokens = self.lock();
        let before = tokens.len();
        tokens.retain(|t| t.id != id);
        let gone = tokens.len() < before;
        if gone {
            self.save(&tokens)?;
        }
        Ok(gone)
    }

    pub fn list(&self) -> Vec<Token> {
        self.lock().clone()
    }

    /// The token this secret is, if any (and note that it was used).
    pub fn check(&self, secret: &str) -> Option<Token> {
        let secret = secret.trim();
        if !secret.starts_with(PREFIX) {
            return None;
        }
        let h = hash(secret);
        let mut tokens = self.lock();
        let now = chrono::Utc::now().timestamp();
        let i = tokens.iter().position(|t| same(&t.sha256, &h))?;
        let stale = tokens[i].last_used_at.is_none_or(|t| now - t >= TOUCH_EVERY);
        if stale {
            tokens[i].last_used_at = Some(now);
            if let Err(e) = self.save(&tokens) {
                tracing::warn!(target: "vesperd", "could not note a token's use: {e:#}");
            }
        }
        Some(tokens[i].clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_token_works_until_it_is_revoked_and_only_its_hash_is_kept() {
        let dir = std::env::temp_dir().join(format!("vesper-tokens-{}", uuid::Uuid::new_v4()));
        let path = dir.join("agent-tokens.json");
        let tokens = Tokens::open(&path).unwrap();
        let (t, secret) = tokens.create("claude-code", &["read".into(), "calls".into()]).unwrap();
        assert!(secret.starts_with(PREFIX) && secret.len() > 60);
        let found = tokens.check(&secret).unwrap();
        assert_eq!(found.id, t.id);
        assert!(found.allows("calls") && !found.allows("phone"));
        assert!(found.last_used_at.is_some());
        assert!(tokens.check("vsp_wrong").is_none() && tokens.check("").is_none());
        let on_disk = std::fs::read_to_string(&path).unwrap();
        assert!(!on_disk.contains(&secret), "the secret never reaches the disk");
        // Reopened from disk, it still works.
        let again = Tokens::open(&path).unwrap();
        assert!(again.check(&secret).is_some());
        assert!(again.revoke(&t.id).unwrap());
        assert!(again.check(&secret).is_none());
        assert!(tokens.create("x", &["admin".into()]).is_err());
        assert!(tokens.create(" ", &["read".into()]).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }
}
