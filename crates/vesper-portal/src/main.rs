//! `vesper-portal` — the sign-in in front of VESPER. vesperd has no accounts:
//! the portal has them. Signing in starts that user's own `vesperd` (its own
//! config, history, voice, fillers, recordings and port; see [`fleet`]), and
//! from then on everything the web app asks goes to that process only.
//! Other agents (MCP, A2A) and the phone provider (Twilio) reach a user's
//! vesperd without a cookie at `/u/<route>/…` (see [`public`]); vesperd
//! checks their tokens and signatures itself. Whatever is forwarded is
//! marked as such (see [`proxy`]), so vesperd never mistakes it for a
//! client on its own machine.
//!
//! ```text
//! browser ──► vesper-portal ──┬─► vesperd (ann)   127.0.0.1:<port>   users/ann/
//!   /login, /logout, /        ├─► vesperd (bob)   127.0.0.1:<port>   users/bob/
//!   everything else: proxied  └─► …
//! agents, Twilio ──► /u/<route>/{mcp, a2a, healthz, .well-known/agent-card.json, telephony/…}
//! ```
//!
//! Run: `vesper-portal [--listen 127.0.0.1:8080] [--home DIR] [--config FILE]
//! [--vesperd FILE] [--signup] [--max-signups 5] [--call-minutes-per-hour 5]
//! [--admin you@gmail.com,…] [--idle-minutes 30]` (or the `VESPER_PORTAL_*`
//! variables). Accounts are Gmail addresses; see [`auth`] for the password rules.
//! A user's vesperd stops at sign-out, or once they are signed in nowhere, no
//! machine used it for `--idle-minutes` and no call runs.
//! `GET /healthz` tells a monitor the portal is up and how many vesperds run.
//! Accounts: `vesper-portal user add|passwd|remove <name>`, `vesper-portal user list`.

mod auth;
mod fleet;
mod http;
mod proxy;
mod public;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use serde_json::json;
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream};
use tracing::{info, warn};
use tracing_subscriber::EnvFilter;

use crate::auth::{Auth, Refused, COOKIE, SESSION_SECS};
use crate::fleet::Fleet;
use crate::http::{Request, Response};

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
    /// A signed-out user's vesperd stops after this many minutes without
    /// machines (`/u/` requests), unless a call runs.
    idle_minutes: u64,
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
            idle_minutes: setting("idle-minutes").map_or(Ok(30), |v| v.parse()).context("--idle-minutes is a number")?,
        })
    }
}

struct Portal {
    auth: Auth,
    fleet: Fleet,
    signup: bool,
    max_signups: usize,
    /// The web app, the classic page and the sign-in page, as served.
    app: String,
    classic: String,
    login: String,
    /// How long machines must leave a signed-out user's vesperd alone before it stops.
    idle: Duration,
}

/// `html` with `data-portal="1"` on its first `<html>` tag (put first, so it
/// wins over one already there); a page without the tag gets one.
fn mark_portal(html: &str) -> String {
    const MARK: &str = " data-portal=\"1\"";
    let lower = html.to_ascii_lowercase(); // same byte offsets
    let mut from = 0;
    while let Some(i) = lower[from..].find("<html") {
        let at = from + i + "<html".len();
        if lower.as_bytes().get(at).is_some_and(|b| b.is_ascii_whitespace() || matches!(b, b'>' | b'/')) {
            return format!("{}{MARK}{}", &html[..at], &html[at..]);
        }
        from = at;
    }
    let at = lower.find("<!doctype").and_then(|d| lower[d..].find('>').map(|e| d + e + 1)).unwrap_or(0);
    format!("{}<html{MARK}>{}", &html[..at], &html[at..])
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
        app: mark_portal(vesper_web::APP),
        classic: mark_portal(vesper_web::CLASSIC),
        login: vesper_web::LOGIN.replacen("data-signup=\"0\"", if s.signup { "data-signup=\"1\"" } else { "data-signup=\"0\"" }, 1),
        idle: Duration::from_secs(s.idle_minutes * 60),
    });
    let listener = TcpListener::bind(&s.listen).await.with_context(|| format!("listening on {}", s.listen))?;
    info!(target: "portal", addr = %listener.local_addr()?, home = %s.home.display(), signup = s.signup, max_signups = s.max_signups, call_minutes_per_hour = s.call_minutes, admins = ?s.admins, idle_minutes = s.idle_minutes, app_built = vesper_web::app_built(), "🚪 VESPER portal open");
    let reaper = tokio::spawn(reap(portal.clone()));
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

/// Every minute, stop each vesperd nobody needs any more: its user is signed
/// in nowhere, no machine used it for `--idle-minutes`, and no call runs
/// (a session that ran out, never signed out, ends here too).
async fn reap(portal: Arc<Portal>) {
    let mut every = tokio::time::interval(Duration::from_secs(60));
    loop {
        every.tick().await;
        for (user, port) in portal.fleet.running().await {
            let needed = portal.auth.signed_in(&user) || !portal.fleet.unused(&user, portal.idle) || fleet::in_call(port).await;
            if !needed && portal.fleet.stop_if_unused(&user, portal.idle).await {
                info!(target: "portal", %user, "⌛ signed out, no machine for a while, no call");
            }
        }
    }
}

/// One request: the portal's own pages, a machine's at `/u/<route>/…`, or
/// (signed in) forwarded to the user's vesperd.
async fn serve(p: &Arc<Portal>, mut stream: TcpStream, peer: std::net::SocketAddr) -> Result<()> {
    let Some(req) = Request::read(&mut stream, peer).await? else { return Ok(()) };
    // Machines: no cookie, and no Origin to check (vesperd checks their tokens and signatures).
    if req.route().starts_with("/u/") {
        return machine(p, stream, req).await;
    }
    // A coding agent's MCP at `/mcp/<user>`: the same as `/u/<route>/mcp`.
    if let Some(rest) = req.route().strip_prefix("/mcp/") {
        let name = rest.split('/').next().unwrap_or("").replace("%40", "@");
        return mcp_alias(p, stream, req, &name).await;
    }
    if req.method == "GET" && req.route() == "/healthz" {
        return send(stream, Response::json(200, &json!({ "status": "ok", "running": p.fleet.count() }))).await;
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
            None if matches!(route, "/" | "/index.html" | "/classic") => Response::redirect("/login"),
            None => Response::json(401, &json!({ "error": "sign in first" })),
            Some(user) => match route {
                _ if req.is_upgrade() => return forward(p, stream, &req, &user, &req.path, None).await,
                "/" | "/index.html" => Response::page(p.app.clone()),
                "/classic" => Response::page(p.classic.clone()),
                "/portal/me" => Response::json(200, &me(&req, &user)),
                _ => return forward(p, stream, &req, &user, &req.path, None).await,
            },
        },
    };
    send(stream, response).await
}

async fn send(mut stream: TcpStream, r: Response) -> Result<()> {
    stream.write_all(&r.bytes()).await?;
    Ok(stream.shutdown().await?)
}

/// What the web app shows the signed-in user: their name, and the base URL
/// other agents and the phone provider reach their VESPER at.
fn me(req: &Request, user: &str) -> serde_json::Value {
    let route = public::route_of(user);
    let proto = if req.https() { "https" } else { "http" };
    let host = req.header("host").unwrap_or("localhost");
    json!({ "name": user, "route": route, "base_url": format!("{proto}://{host}/u/{route}") })
}

/// `/u/<route>/<rest>`: another agent or the phone provider, without a
/// cookie. Only [`public::allowed`] paths of an existing account go through,
/// to `/<rest>` (starting the user's vesperd if need be); anything else is
/// not found.
async fn machine(p: &Arc<Portal>, stream: TcpStream, req: Request) -> Result<()> {
    let target = match public::split(&req.path) {
        Some((route, rest)) if public::allowed(rest, req.is_upgrade()) => account(p, route).await.map(|user| (user, route, rest)),
        _ => None,
    };
    let Some((user, route, rest)) = target else {
        return send(stream, Response::json(404, &json!({ "error": "not found" }))).await;
    };
    let _in_use = p.fleet.machine(&user);
    forward(p, stream, &req, &user, rest, Some(&format!("/u/{route}"))).await
}

/// `/mcp/<user>`: that account's vesperd answers at `/mcp`, as through its
/// public route.
async fn mcp_alias(p: &Arc<Portal>, stream: TcpStream, req: Request, name: &str) -> Result<()> {
    let user = auth::canonical(name);
    let known = auth::valid_name(&user) && {
        let (p, u) = (p.clone(), user.clone());
        tokio::task::spawn_blocking(move || p.auth.names().is_ok_and(|l| l.contains(&u))).await?
    };
    if !known {
        return send(stream, Response::json(404, &json!({ "error": "no such VESPER" }))).await;
    }
    let _in_use = p.fleet.machine(&user);
    forward(p, stream, &req, &user, "/mcp", Some(&format!("/u/{}", public::route_of(&user)))).await
}

/// The account whose route is `route` (few accounts: all are checked).
async fn account(p: &Arc<Portal>, route: &str) -> Option<String> {
    let portal = p.clone();
    match tokio::task::spawn_blocking(move || portal.auth.names()).await {
        Ok(Ok(names)) => public::user_of(&names, route).map(str::to_string),
        Ok(Err(e)) => {
            warn!(target: "portal", "reading the accounts: {e:#}");
            None
        }
        Err(_) => None,
    }
}

/// Hand the connection to `user`'s vesperd (starting it if need be): the
/// request rebuilt for `path` (see [`proxy::upstream`]; `prefix` for a
/// public `/u/<route>` path), then its answer.
async fn forward(p: &Arc<Portal>, mut stream: TcpStream, req: &Request, user: &str, path: &str, prefix: Option<&str>) -> Result<()> {
    let vesperd = match p.fleet.port(user).await {
        Ok(port) => TcpStream::connect(("127.0.0.1", port)).await.map_err(anyhow::Error::from),
        Err(e) => Err(e),
    };
    let vesperd = match vesperd {
        Ok(v) => v,
        Err(e) => {
            warn!(target: "portal", user, "vesperd not reached: {e:#}");
            // Machines are not told why (folders, names); the user is.
            let error = if prefix.is_some() { "This VESPER is not available right now.".to_string() } else { format!("Your VESPER could not start: {e:#}") };
            return send(stream, Response::json(502, &json!({ "error": error }))).await;
        }
    };
    proxy::relay(&mut stream, vesperd, &proxy::upstream(req, path, prefix), req.is_upgrade()).await?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_is_marked_as_served_by_the_portal() {
        let mark = |html: &str| mark_portal(html);
        assert_eq!(mark("<!doctype html>\n<html lang=\"en\">\n<head>"), "<!doctype html>\n<html data-portal=\"1\" lang=\"en\">\n<head>");
        assert_eq!(mark("<!DOCTYPE html><HTML LANG=\"en\" class=\"dark\">"), "<!DOCTYPE html><HTML data-portal=\"1\" LANG=\"en\" class=\"dark\">");
        assert_eq!(mark("<html>"), "<html data-portal=\"1\">");
        assert_eq!(mark("<html\n  lang=en>"), "<html data-portal=\"1\"\n  lang=en>");
        assert_eq!(mark("<htmlish><html lang=en><html>"), "<htmlish><html data-portal=\"1\" lang=en><html>", "the first real one");
        assert_eq!(mark("<html data-portal=\"0\">"), "<html data-portal=\"1\" data-portal=\"0\">", "the first attribute wins");
        assert_eq!(mark("<!doctype html><head>"), "<!doctype html><html data-portal=\"1\"><head>", "no tag: one is added");
        assert_eq!(mark("<p>hi</p>"), "<html data-portal=\"1\"><p>hi</p>");
        for page in [vesper_web::APP, vesper_web::CLASSIC] {
            assert_eq!(mark(page).matches("data-portal=\"1\"").count(), page.matches("data-portal=\"1\"").count() + 1);
        }
    }

    #[test]
    fn me_names_the_users_public_base_url() {
        let head = "GET /portal/me HTTP/1.1\r\nHost: v.example.com\r\nX-Forwarded-Proto: https\r\n\r\n";
        let req = Request::parse(head.as_bytes(), "127.0.0.1:1".parse().unwrap()).unwrap();
        let me = me(&req, "annsmith@gmail.com");
        assert_eq!(me, json!({ "name": "annsmith@gmail.com", "route": "1a0f5da0e3889bd0", "base_url": "https://v.example.com/u/1a0f5da0e3889bd0" }));
    }
}
