//! One `vesperd` per signed-in user, each in its own folder
//! `<home>/users/<name>/`:
//!
//! - `config.toml` — a copy of the portal's config template, made on first
//!   sign-in (the user's enrolled voice is saved into it later); `[remote]`
//!   is set on every start to this process's own loopback port;
//! - `data/` — everything that vesperd keeps (`VESPER_SOCKET` points here):
//!   history, call recordings, provider traces, vectors, voice;
//! - `vesperd.log` — its log.
//!
//! The user's process starts at sign-in, or at the first request for it (a
//! machine's too, at `/u/<route>/…`). It stops at sign-out; once the user is
//! signed in nowhere, no machine used it for a while and no call runs (see
//! [`Fleet::unused`], [`in_call`]); or when the portal stops.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{bail, Context};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};
use tokio::sync::Mutex;
use tracing::{info, warn};

pub struct Fleet {
    home: PathBuf,
    template: PathBuf,
    vesperd: PathBuf,
    /// Each user's call time in any 60 minutes (0: no limit).
    call_minutes: u32,
    /// Accounts without the call limit.
    admins: Vec<String>,
    /// Each user's process (`None`: not running), behind its own lock so one
    /// user's start never holds up another's requests.
    procs: std::sync::Mutex<HashMap<String, Arc<Mutex<Option<Proc>>>>>,
    /// Machines' use of each user's vesperd (`/u/` requests).
    activity: std::sync::Mutex<HashMap<String, Activity>>,
}

/// When machines last used a user's vesperd, and how many are connected.
#[derive(Clone, Copy)]
struct Activity {
    last: Instant,
    open: usize,
}

/// A machine's connection to a user's vesperd: it counts as in use until
/// this drops (and as used at both ends).
pub struct InUse<'a> {
    fleet: &'a Fleet,
    user: String,
}

impl Drop for InUse<'_> {
    fn drop(&mut self) {
        self.fleet.note(&self.user, |open| open.saturating_sub(1));
    }
}

struct Proc {
    child: Child,
    port: u16,
}

impl Fleet {
    /// `home`: where users' folders go; `template`: the config every new user
    /// starts from (API keys and all); `vesperd`: the daemon's binary;
    /// `call_minutes`: each user's call time in any 60 minutes (0: no limit),
    /// except for `admins`.
    pub fn new(home: &Path, template: &Path, vesperd: &Path, call_minutes: u32, admins: Vec<String>) -> Self {
        Self { home: home.to_path_buf(), template: template.to_path_buf(), vesperd: vesperd.to_path_buf(), call_minutes, admins, procs: Default::default(), activity: Default::default() }
    }

    fn slot(&self, user: &str) -> Arc<Mutex<Option<Proc>>> {
        self.procs.lock().unwrap_or_else(|p| p.into_inner()).entry(user.to_string()).or_default().clone()
    }

    /// The port of `user`'s vesperd, started first if it is not running.
    pub async fn port(&self, user: &str) -> anyhow::Result<u16> {
        let slot = self.slot(user);
        let mut proc = slot.lock().await;
        if let Some(p) = proc.as_mut() {
            match p.child.try_wait()? {
                None => return Ok(p.port),
                Some(status) => warn!(target: "portal", user, %status, "vesperd had stopped; starting it again"),
            }
        }
        let started = self.start(user).await?;
        let port = started.port;
        *proc = Some(started);
        Ok(port)
    }

    /// Stop `user`'s vesperd (it ends any call and saves it first).
    pub async fn stop(&self, user: &str) {
        self.stop_unless(user, || false).await;
    }

    /// Stop `user`'s vesperd if it is still [`Self::unused`] for `idle`:
    /// asked under its lock, so a machine arriving meanwhile either keeps it
    /// or starts it again. Whether it stopped.
    pub async fn stop_if_unused(&self, user: &str, idle: Duration) -> bool {
        self.stop_unless(user, || !self.unused(user, idle)).await
    }

    /// Stop `user`'s vesperd unless `keep()` (asked under its lock).
    async fn stop_unless(&self, user: &str, keep: impl Fn() -> bool) -> bool {
        let slot = self.slot(user);
        let mut proc = slot.lock().await;
        if keep() {
            return false;
        }
        let Some(mut p) = proc.take() else { return false };
        terminate(&mut p.child).await;
        info!(target: "portal", user, "⏹ vesperd stopped");
        true
    }

    /// A machine starts using `user`'s vesperd (until the guard drops).
    pub fn machine(&self, user: &str) -> InUse<'_> {
        self.note(user, |open| open + 1);
        InUse { fleet: self, user: user.to_string() }
    }

    /// Machines used `user`'s vesperd now; `open` changes their count.
    fn note(&self, user: &str, open: fn(usize) -> usize) {
        let mut all = self.activity.lock().unwrap_or_else(|p| p.into_inner());
        let a = all.entry(user.to_string()).or_insert(Activity { last: Instant::now(), open: 0 });
        *a = Activity { last: Instant::now(), open: open(a.open) };
    }

    /// Whether no machine is connected to `user`'s vesperd and none used it
    /// for `idle`.
    pub fn unused(&self, user: &str, idle: Duration) -> bool {
        self.activity.lock().unwrap_or_else(|p| p.into_inner()).get(user).is_none_or(|a| a.open == 0 && a.last.elapsed() >= idle)
    }

    /// The users whose vesperd is running, with its port.
    pub async fn running(&self) -> Vec<(String, u16)> {
        let slots: Vec<(String, Arc<Mutex<Option<Proc>>>)> = self.procs.lock().unwrap_or_else(|p| p.into_inner()).iter().map(|(u, s)| (u.clone(), s.clone())).collect();
        let mut users = Vec::new();
        for (user, slot) in slots {
            if let Some(p) = slot.lock().await.as_ref() {
                users.push((user, p.port));
            }
        }
        users
    }

    /// How many vesperds run, without waiting (one starting or stopping counts).
    pub fn count(&self) -> usize {
        let slots: Vec<Arc<Mutex<Option<Proc>>>> = self.procs.lock().unwrap_or_else(|p| p.into_inner()).values().cloned().collect();
        slots.iter().filter(|s| !s.try_lock().is_ok_and(|p| p.is_none())).count()
    }

    /// Stop every user's vesperd.
    pub async fn stop_all(&self) {
        let users: Vec<String> = self.procs.lock().unwrap_or_else(|p| p.into_inner()).keys().cloned().collect();
        for user in users {
            self.stop(&user).await;
        }
    }

    /// `user`'s call time in any 60 minutes (0: no limit).
    fn call_minutes_for(&self, user: &str) -> u32 {
        if self.admins.iter().any(|a| a == user) { 0 } else { self.call_minutes }
    }

    pub fn user_dir(&self, user: &str) -> PathBuf {
        self.home.join("users").join(user)
    }

    async fn start(&self, user: &str) -> anyhow::Result<Proc> {
        let dir = self.user_dir(user);
        std::fs::create_dir_all(dir.join("data")).with_context(|| format!("creating {}", dir.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
        }
        // ponytail: the port is free when picked, not reserved; a clash fails this start and the next request retries.
        let port = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?.port();
        let config = dir.join("config.toml");
        write_config(&self.template, &config, port, self.call_minutes_for(user))?;
        let env = [("VESPER_CONFIG", config.clone()), ("VESPER_SOCKET", dir.join("data").join("vesperd.sock"))];
        // A config vesperd cannot load would leave its door closed: check first.
        let check = Command::new(&self.vesperd).envs(env.clone()).arg("--check-config").output().await.with_context(|| format!("running {}", self.vesperd.display()))?;
        if !check.status.success() {
            bail!("{} is not a valid vesperd config: {}", config.display(), String::from_utf8_lossy(&check.stderr).trim());
        }
        let log = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("vesperd.log"))?;
        let mut child = Command::new(&self.vesperd)
            .envs(env)
            .current_dir(&dir)
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log)
            .kill_on_drop(true)
            .spawn()
            .with_context(|| format!("starting {}", self.vesperd.display()))?;
        // Ready once its door answers; or it stopped (its log says why).
        loop {
            if let Some(status) = child.try_wait()? {
                bail!("vesperd for {user} stopped at start ({status}); see {}", dir.join("vesperd.log").display());
            }
            if tokio::net::TcpStream::connect(("127.0.0.1", port)).await.is_ok() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        info!(target: "portal", user, port, pid = child.id(), "▶ vesperd started");
        Ok(Proc { child, port })
    }
}

/// `config` (first made from `template`, without anyone's enrolled voice)
/// with `[remote]` on loopback `port`, control on (calls start from the
/// browser) and the portal's call limit.
fn write_config(template: &Path, config: &Path, port: u16, call_minutes: u32) -> anyhow::Result<()> {
    let from = if config.is_file() { config } else { template };
    let text = std::fs::read_to_string(from).with_context(|| format!("reading {}", from.display()))?;
    let mut doc: toml::Table = toml::from_str(&text).with_context(|| format!("parsing {}", from.display()))?;
    if from == template {
        if let Some(vad) = doc.get_mut("vad").and_then(|v| v.as_table_mut()) {
            vad.insert("voiceprint".into(), "".into()); // a new user enrolls their own
        }
    }
    let remote = doc.entry("remote").or_insert_with(|| toml::Table::new().into());
    let remote = remote.as_table_mut().context("[remote] is not a table")?;
    remote.insert("listen".into(), format!("127.0.0.1:{port}").into());
    remote.insert("control".into(), true.into());
    let limits = doc.entry("limits").or_insert_with(|| toml::Table::new().into()).as_table_mut().context("[limits] is not a table")?;
    limits.insert("call_minutes_per_hour".into(), i64::from(call_minutes).into());
    std::fs::write(config, toml::to_string(&doc)?)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(config, std::fs::Permissions::from_mode(0o600))?; // it holds API keys
    }
    Ok(())
}

/// Whether the vesperd on `port` is in a call, by its `/healthz`; one that
/// does not answer (in 5 s) is taken as not.
pub async fn in_call(port: u16) -> bool {
    let ask = async {
        let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port)).await?;
        s.write_all(b"GET /healthz HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n").await?;
        let mut answer = Vec::new();
        s.take(64 * 1024).read_to_end(&mut answer).await?;
        std::io::Result::Ok(answer)
    };
    matches!(tokio::time::timeout(Duration::from_secs(5), ask).await, Ok(Ok(answer)) if calling(&answer))
}

/// `"call": true` in a `/healthz` answer (head and body).
fn calling(answer: &[u8]) -> bool {
    let body = crate::http::find(answer, b"\r\n\r\n").map_or(&[][..], |i| &answer[i + 4..]);
    let json = match (body.iter().position(|&b| b == b'{'), body.iter().rposition(|&b| b == b'}')) {
        (Some(a), Some(z)) if a < z => &body[a..=z],
        _ => return false,
    };
    serde_json::from_slice::<serde_json::Value>(json).ok().and_then(|v| v.get("call")?.as_bool()).unwrap_or(false)
}

/// SIGTERM (vesperd ends the call and saves it), then wait for it.
async fn terminate(child: &mut Child) {
    #[cfg(unix)]
    if let Some(pid) = child.id() {
        // SAFETY: signalling our own child process by its pid.
        unsafe { libc::kill(pid as i32, libc::SIGTERM) };
        let _ = child.wait().await;
        return;
    }
    let _ = child.kill().await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_users_config_keeps_its_changes_and_gets_its_own_port() {
        let dir = std::env::temp_dir().join(format!("vesper-fleet-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (template, config) = (dir.join("template.toml"), dir.join("config.toml"));
        std::fs::write(&template, "[remote]\nlisten = \"0.0.0.0:7878\"\n\n[vad]\nvoiceprint = \"/admin/voiceprint.json\"\n").unwrap();
        write_config(&template, &config, 4001, 5).unwrap();
        let doc: toml::Table = toml::from_str(&std::fs::read_to_string(&config).unwrap()).unwrap();
        assert_eq!(doc["remote"]["listen"].as_str(), Some("127.0.0.1:4001"));
        assert_eq!(doc["remote"]["control"].as_bool(), Some(true));
        assert_eq!(doc["vad"]["voiceprint"].as_str(), Some(""), "not the template's voice");
        assert_eq!(doc["limits"]["call_minutes_per_hour"].as_integer(), Some(5));

        // vesperd saved the user's voice; the next start keeps it.
        std::fs::write(&config, std::fs::read_to_string(&config).unwrap().replace("voiceprint = \"\"", "voiceprint = \"/v.json\"")).unwrap();
        write_config(&template, &config, 4002, 5).unwrap();
        let doc: toml::Table = toml::from_str(&std::fs::read_to_string(&config).unwrap()).unwrap();
        assert_eq!((doc["remote"]["listen"].as_str(), doc["vad"]["voiceprint"].as_str()), (Some("127.0.0.1:4002"), Some("/v.json")));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn admins_have_no_call_limit() {
        let fleet = Fleet::new(Path::new("/tmp"), Path::new("/tmp/c.toml"), Path::new("vesperd"), 5, vec!["sagardeka2299@gmail.com".into()]);
        assert_eq!(fleet.call_minutes_for("sagardeka2299@gmail.com"), 0);
        assert_eq!(fleet.call_minutes_for("annsmith@gmail.com"), 5);
    }

    #[test]
    fn a_vesperd_is_in_use_while_machines_are_connected_and_for_a_while_after() {
        let fleet = Fleet::new(Path::new("/tmp"), Path::new("/tmp/c.toml"), Path::new("vesperd"), 5, vec![]);
        const ANN: &str = "annsmith@gmail.com";
        let hour = Duration::from_secs(3600);
        assert!(fleet.unused(ANN, hour), "never used");
        let first = fleet.machine(ANN);
        let second = fleet.machine(ANN);
        assert!(!fleet.unused(ANN, Duration::ZERO), "connected");
        drop(first);
        assert!(!fleet.unused(ANN, Duration::ZERO), "one still connected");
        drop(second);
        assert!(fleet.unused(ANN, Duration::ZERO));
        assert!(!fleet.unused(ANN, hour), "used just now");
        assert!(fleet.unused("bobjones@gmail.com", hour), "each user apart");
    }

    #[test]
    fn a_call_shows_in_the_health_answer() {
        let ok = |body: &str| calling(format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\n\r\n{body}").as_bytes());
        assert!(ok(r#"{"status":"ok","call":true}"#));
        assert!(!ok(r#"{"status":"ok","call":false}"#));
        assert!(ok("1b\r\n{\"status\":\"ok\",\"call\":true}\r\n0\r\n\r\n"), "chunked");
        assert!(!ok("not found"));
        assert!(!calling(b""));
    }

    #[tokio::test]
    async fn a_vesperd_that_does_not_answer_is_not_in_a_call() {
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        assert!(!in_call(port).await);
    }
}
