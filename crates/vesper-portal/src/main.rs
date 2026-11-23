//! `vesper-portal` — the sign-in in front of VESPER. vesperd has no accounts:
//! the portal has them. Signing in starts that user's own `vesperd` (its own
//! config, history, voice, fillers, recordings and port; see [`fleet`]), and
//! from then on everything the web app asks goes to that process only.
//!
//! ```text
//! browser ──► vesper-portal ──┬─► vesperd (ann)   127.0.0.1:<port>   users/ann/
//!   /login, /logout, /        ├─► vesperd (bob)   127.0.0.1:<port>   users/bob/
//!   everything else: proxied  └─► …
//! ```
//!
//! Run: `vesper-portal [--listen 127.0.0.1:8080] [--home DIR] [--config FILE]
//! [--vesperd FILE] [--signup] [--max-signups 5] [--call-minutes-per-hour 5]
//! [--admin you@gmail.com,…]` (or the `VESPER_PORTAL_*`
//! variables). Accounts are Gmail addresses; see [`auth`] for the password rules.
//! Accounts: `vesper-portal user add|passwd|remove <name>`, `vesper-portal user list`.

mod auth;
mod fleet;
mod http;

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result};
use serde_json::json;
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream};
use tracing::{info, warn};
use tracing_subscriber::EnvFilter;

use crate::auth::{Auth, Refused, COOKIE, SESSION_SECS};
use crate::fleet::Fleet;
use crate::http::{Request, Response};

const INDEX: &str = include_str!("../../../web/index.html");
const LOGIN: &str = include_str!("../../../web/login.html");

/// `--name value`, else `$VESPER_PORTAL_<NAME>`.
fn setting(name: &str) -> Option<String> {
    let args: Vec<String> = std::env::args().collect();
    let flag = format!("--{name}");
    args.iter().position(|a| *a == flag).and_then(|i| args.get(i + 1).cloned()).or_else(|| std::env::var(format!("VESPER_PORTAL_{}", name.to_uppercase())).ok()).filter(|v| !v.is_empty())
}

struct Settings {
    listen: String,
    /// Accounts and users' folders.
    home: PathBuf,
    /// The config new users start from.
    config: PathBuf,
    vesperd: PathBuf,
    signup: bool,
    /// Sign-up stops once there are this many accounts.
    max_signups: usize,
    /// Each user's call time in any 60 minutes (0: no limit).
    call_minutes: u32,
    /// Accounts without the call limit (comma-separated Gmail addresses).
    admins: Vec<String>,
}

impl Settings {
    fn read() -> Result<Self> {
        let next_to_me = std::env::current_exe()?.with_file_name("vesperd");
        Ok(Self {
            listen: setting("listen").unwrap_or_else(|| "127.0.0.1:8080".into()),
            home: setting("home").map(PathBuf::from).unwrap_or_else(|| dirs::data_dir().unwrap_or_else(|| PathBuf::from(".")).join("vesper-portal")),
            config: setting("config").map_or_else(|| PathBuf::from("config.toml"), PathBuf::from),
            vesperd: setting("vesperd").map_or(next_to_me, PathBuf::from),
            signup: std::env::args().any(|a| a == "--signup") || std::env::var("VESPER_PORTAL_SIGNUP").is_ok_and(|v| v == "1" || v == "true"),
            max_signups: setting("max-signups").map_or(Ok(5), |v| v.parse()).context("--max-signups is a number")?,
            call_minutes: setting("call-minutes-per-hour").map_or(Ok(5), |v| v.parse()).context("--call-minutes-per-hour is a number")?,
            admins: setting("admin").unwrap_or_default().split(',').map(auth::canonical).filter(|a| !a.is_empty()).collect(),
        })
    }
}

struct Portal {
    auth: Auth,
    fleet: Fleet,
    signup: bool,
    max_signups: usize,
    index: String,
    login: String,
}

fn main() -> Result<()> {
    let settings = Settings::read()?;
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("user") {
        return users(&settings, &args[1..]);
    }
    tracing_subscriber::fmt().with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"))).with_target(true).compact().init();
    tokio::runtime::Builder::new_multi_thread().enable_all().build()?.block_on(run(settings))
}

async fn run(mut s: Settings) -> Result<()> {
    anyhow::ensure!(s.config.is_file(), "no config template at {} (--config)", s.config.display());
    anyhow::ensure!(s.vesperd.is_file(), "no vesperd at {} (--vesperd)", s.vesperd.display());
    // Users' vesperds run in their own folders: absolute paths only.
    (s.config, s.vesperd) = (std::fs::canonicalize(&s.config)?, std::fs::canonicalize(&s.vesperd)?);
    let auth = Auth::open(&s.home.join("auth.sqlite"))?;
    if auth.list()?.is_empty() {
        warn!(target: "portal", "no accounts yet: make one with `vesper-portal user add <name>`");
    }
    let portal = Arc::new(Portal {
        auth,
        fleet: Fleet::new(&s.home, &s.config, &s.vesperd, s.call_minutes, s.admins.clone()),
        signup: s.signup,
        max_signups: s.max_signups,
        index: INDEX.replacen("<html lang=\"en\">", "<html lang=\"en\" data-portal=\"1\">", 1),
        login: LOGIN.replacen("data-signup=\"0\"", if s.signup { "data-signup=\"1\"" } else { "data-signup=\"0\"" }, 1),
    });
    let listener = TcpListener::bind(&s.listen).await.with_context(|| format!("listening on {}", s.listen))?;
    info!(target: "portal", addr = %listener.local_addr()?, home = %s.home.display(), signup = s.signup, max_signups = s.max_signups, call_minutes_per_hour = s.call_minutes, admins = ?s.admins, "🚪 VESPER portal open");
    // A user whose session ran out (never signed out) has their VESPER stopped too.
    let reaper = {
        let portal = portal.clone();
        tokio::spawn(async move {
            let mut every = tokio::time::interval(std::time::Duration::from_secs(60));
            loop {
                every.tick().await;
                for user in portal.fleet.running().await {
                    if !portal.auth.signed_in(&user) {
                        info!(target: "portal", %user, "⌛ session over");
                        portal.fleet.stop(&user).await;
                    }
                }
            }
        })
    };
    let accept = {
        let portal = portal.clone();
        tokio::spawn(async move {
            while let Ok((stream, peer)) = listener.accept().await {
                let portal = portal.clone();
                tokio::spawn(async move {
                    if let Err(e) = serve(&portal, stream, peer).await {
                        tracing::debug!(target: "portal", %peer, "connection ended: {e:#}");
                    }
                });
            }
        })
    };
    stopped().await;
    accept.abort();
    reaper.abort();
    info!(target: "portal", "stopping every user's vesperd");
    portal.fleet.stop_all().await;
    Ok(())
}

/// One request: the portal's own pages, or (signed in) forwarded to the
/// user's vesperd for the rest of the connection.
async fn serve(p: &Arc<Portal>, mut stream: TcpStream, peer: std::net::SocketAddr) -> Result<()> {
    let Some(req) = Request::read(&mut stream, peer).await? else { return Ok(()) };
    // A coding agent's MCP requests: no cookie, so no origin to check; the
    // user's vesperd checks their bearer token.
    if let Some(rest) = req.route().strip_prefix("/mcp/") {
        let user = auth::canonical(&rest.split('/').next().unwrap_or("").replace("%40", "@"));
        let known = auth::valid_name(&user) && {
            let (p, u) = (p.clone(), user.clone());
            tokio::task::spawn_blocking(move || p.auth.list().is_ok_and(|l| l.iter().any(|x| x.name == u))).await?
        };
        if !known {
            return send(stream, Response::json(404, &json!({ "error": "no such VESPER" }))).await;
        }
        return proxy(p, stream, req, &user).await;
    }
    if (req.method == "POST" || req.is_upgrade()) && !req.same_origin() {
        return send(stream, Response::new(403, "text/plain", "wrong origin")).await;
    }
    let token = req.cookie(COOKIE).map(str::to_string);
    let user = match &token {
        Some(t) => {
            let (p, t) = (p.clone(), t.clone());
            tokio::task::spawn_blocking(move || p.auth.user_of(&t)).await?
        }
        None => None,
    };
    let response = match (req.method.as_str(), req.route()) {
        ("GET", "/login") if user.is_some() => Response::redirect("/"),
        ("GET", "/login") => Response::page(p.login.clone()),
        ("POST", "/login") => sign_in(p, &req, false).await?,
        ("POST", "/signup") if p.signup => sign_in(p, &req, true).await?,
        ("POST", "/logout") => {
            if let Some(t) = token {
                p.auth.sign_out(&t);
            }
            // Signed out everywhere, and their VESPER stops.
            if let Some(u) = &user {
                p.auth.sign_out_everywhere(u);
                p.fleet.stop(u).await;
                info!(target: "portal", user = %u, "👋 signed out");
            }
            Response::json(200, &json!({})).header("Set-Cookie", cookie(&req, "", 0))
        }
        (_, route) => match user {
            None if matches!(route, "/" | "/index.html") => Response::redirect("/login"),
            None => Response::json(401, &json!({ "error": "sign in first" })),
            Some(user) => match route {
                _ if req.is_upgrade() => return proxy(p, stream, req, &user).await,
                "/" | "/index.html" => Response::page(p.index.clone()),
                "/portal/me" => Response::json(200, &json!({ "name": user })),
                _ => return proxy(p, stream, req, &user).await,
            },
        },
    };
    send(stream, response).await
}

async fn send(mut stream: TcpStream, r: Response) -> Result<()> {
    stream.write_all(&r.bytes()).await?;
    Ok(stream.shutdown().await?)
}

/// Hand the connection to `user`'s vesperd (starting it if need be): the
/// request as it came, then bytes both ways (HTTP or WebSocket).
async fn proxy(p: &Arc<Portal>, mut stream: TcpStream, req: Request, user: &str) -> Result<()> {
    let port = match p.fleet.port(user).await {
        Ok(port) => port,
        Err(e) => {
            warn!(target: "portal", user, "vesperd not started: {e:#}");
            return send(stream, Response::json(502, &json!({ "error": format!("Your VESPER could not start: {e:#}") }))).await;
        }
    };
    let mut upstream = TcpStream::connect(("127.0.0.1", port)).await?;
    upstream.write_all(&req.raw).await?;
    tokio::io::copy_bidirectional(&mut stream, &mut upstream).await?;
    Ok(())
}

/// The session cookie (`max_age` 0 removes it); `Secure` behind HTTPS.
fn cookie(req: &Request, token: &str, max_age: i64) -> String {
    let secure = if req.https() { "; Secure" } else { "" };
    format!("{COOKIE}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age={max_age}{secure}")
}

/// `POST /login` `{"name","password"}` (or `/signup`: make the account
/// first). Signed in: the cookie, and the user's vesperd starts warming up.
async fn sign_in(p: &Arc<Portal>, req: &Request, new: bool) -> Result<Response> {
    #[derive(serde::Deserialize)]
    struct Form {
        name: String,
        password: String,
    }
    let Ok(form) = serde_json::from_slice::<Form>(&req.body) else {
        return Ok(Response::json(400, &json!({ "error": "Send your Gmail address and a password." })));
    };
    let name = auth::canonical(&form.name);
    let (portal, ip, who, max) = (p.clone(), req.ip(), name.clone(), p.max_signups);
    // Signing in again from this browser replaces its old session.
    if let Some(old) = req.cookie(COOKIE) {
        p.auth.sign_out(old);
    }
    let outcome = tokio::task::spawn_blocking(move || {
        if new {
            portal.auth.add_capped(&who, &form.password, max).map_err(|e| Err(format!("{e:#}")))?;
            info!(target: "portal", name = %who, "👤 new account");
        }
        portal.auth.sign_in(&who, &form.password, &ip).map_err(Ok)
    })
    .await?;
    Ok(match outcome {
        Ok(token) => {
            info!(target: "portal", %name, "🔑 signed in");
            let warm = p.clone();
            let user = name.clone();
            tokio::spawn(async move {
                if let Err(e) = warm.fleet.port(&user).await {
                    warn!(target: "portal", %user, "vesperd not started: {e:#}");
                }
            });
            Response::json(200, &json!({ "name": name })).header("Set-Cookie", cookie(req, &token, SESSION_SECS))
        }
        Err(Err(message)) => Response::json(400, &json!({ "error": message })),
        Err(Ok(Refused::Wrong)) => Response::json(401, &json!({ "error": "Wrong email or password." })),
        Err(Ok(Refused::Locked)) => Response::json(429, &json!({ "error": "Too many wrong passwords. Try again in 15 minutes." })),
    })
}

/// Ctrl-C or SIGTERM.
async fn stopped() {
    #[cfg(unix)]
    {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("SIGTERM handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
}

/// `vesper-portal user add|passwd|remove <gmail>`, `vesper-portal user list`
/// (`add` ignores the sign-up cap).
fn users(s: &Settings, args: &[String]) -> Result<()> {
    let auth = Auth::open(&s.home.join("auth.sqlite"))?;
    let name = args.get(1).map(|n| auth::canonical(n));
    let when = |t: i64| chrono::DateTime::from_timestamp(t, 0).map_or_else(|| "?".into(), |d| d.format("%Y-%m-%d %H:%M UTC").to_string());
    match (args.first().map(String::as_str), name) {
        (Some("add"), Some(name)) => {
            auth.add(&name, &password()?)?;
            println!("✅ {name} can sign in");
        }
        (Some("passwd"), Some(name)) => {
            auth.set_password(&name, &password()?)?;
            println!("✅ new password for {name} (signed out everywhere)");
        }
        (Some("remove"), Some(name)) => {
            auth.remove(&name)?;
            println!("✅ {name} removed (their folder stays: {})", s.home.join("users").join(&name).display());
        }
        (Some("list"), _) => {
            for u in auth.list()? {
                println!("{:<34} created {}   last sign-in {}", u.name, when(u.created_at), u.last_sign_in.map_or_else(|| "never".into(), when));
            }
        }
        _ => anyhow::bail!("usage: vesper-portal user add|passwd|remove <you@gmail.com> · vesper-portal user list"),
    }
    Ok(())
}

/// The password: `VESPER_PASSWORD`, else typed (hidden, twice) or piped in.
fn password() -> Result<String> {
    use std::io::{BufRead, IsTerminal};
    if let Ok(p) = std::env::var("VESPER_PASSWORD") {
        return Ok(p);
    }
    let tty = std::io::stdin().is_terminal();
    let read = |prompt: &str| -> Result<String> {
        if tty {
            eprint!("{prompt}");
            let _ = std::process::Command::new("stty").arg("-echo").status();
        }
        let mut line = String::new();
        let read = std::io::stdin().lock().read_line(&mut line);
        if tty {
            let _ = std::process::Command::new("stty").arg("echo").status();
            eprintln!();
        }
        read?;
        Ok(line.trim_end_matches(['\r', '\n']).to_string())
    };
    let first = read("Password: ")?;
    if tty && read("Again: ")? != first {
        anyhow::bail!("the passwords differ");
    }
    Ok(first)
}
