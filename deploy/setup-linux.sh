#!/usr/bin/env bash
# VESPER on a Linux server, in one go: system packages, Rust, Node.js, the web
# app, the build, the voice splitter model, the first account, HTTPS (optional),
# then run (in this terminal, e.g. inside tmux, or as a systemd service).
# Safe to run again: it skips what is done (run it again to update after a git pull).
#
#   tmux new -s vesper
#   ./deploy/setup-linux.sh        # 1st run: makes ~/vesper/config.toml and stops
#   nano ~/vesper/config.toml      # put your API keys in
#   ./deploy/setup-linux.sh        # builds, asks for the first account, runs
#   Ctrl-b d                       # leave it running; `tmux attach -t vesper` to come back
#
# Or, instead of tmux, a systemd service that starts at boot and restarts by itself:
#   SYSTEMD=1 ./deploy/setup-linux.sh   # installs deploy/vesper-portal.service; journal-free log in $VESPER_HOME/portal.log
#
# Settings (environment variables):
#   VESPER_HOME     where everything lives            (default ~/vesper)
#   DOMAIN          a domain whose DNS points here: HTTPS through Caddy on 80/443.
#                   Browsers only give the mic to HTTPS pages (or localhost).
#   LISTEN          the portal's address              (default 0.0.0.0:8080; 127.0.0.1:8080 with DOMAIN)
#   ADMIN_USER, ADMIN_PASSWORD   the first account (a Gmail address), without being asked
#   SIGNUP=1        people make their own accounts on the sign-in page (they spend your API credits);
#                   then no first account is asked for
#   MAX_SIGNUPS     sign-up stops at this many accounts (default 5)
#   CALL_MINUTES_PER_HOUR   each user's call time in any 60 minutes (default 5; 0: no limit)
#   ADMIN_EMAIL     accounts without that limit, comma-separated (default sagardeka2299@gmail.com)
#   CLEAN=1         delete the Rust build folder afterwards (frees several GB; the next update builds from scratch)
#   SKIP_BUILD=1    only run what is installed
#   SYSTEMD=1       install and (re)start the vesper-portal systemd service (runs as this user)
#                   instead of running the portal in this terminal
#
# Also installed when missing: cmake (WebRTC calls build libopus) and, when web/app
# is there, Node.js 22 (the distro's when it is 20 or newer, else NodeSource) to
# build the web app (web/dist/index.html, embedded into vesperd and the portal).
# WebRTC calls send audio over UDP: set [webrtc] public_ip, port_min and port_max
# (e.g. 40000-40100) in the config and open that UDP range in the firewall; this
# script changes neither.
set -euo pipefail

REPO="$(cd "$(dirname "$0")/.." && pwd)"
VESPER_HOME="${VESPER_HOME:-$HOME/vesper}"
BIN="$VESPER_HOME/bin"
MODELS="$VESPER_HOME/models"
PORTAL_HOME="$VESPER_HOME/portal"
CONFIG="$VESPER_HOME/config.toml"

step() { printf '\n\033[1m▶ %s\033[0m\n' "$*"; }
warn() { printf '\033[33m⚠️  %s\033[0m\n' "$*"; }
as_root() { if [ "$(id -u)" = 0 ]; then "$@"; else sudo "$@"; fi; }

[ "$(uname -s)" = Linux ] || { echo "❌ This script is for Linux."; exit 1; }
mkdir -p "$VESPER_HOME"

# ── 1. The config: API keys first, nothing works without them ─────────────────
if [ ! -f "$CONFIG" ]; then
  cp "$REPO/config.example.toml" "$CONFIG"
  chmod 600 "$CONFIG"
  echo "✅ Made $CONFIG"
  echo "   Put your API keys in it (the [providers.*] sections), then run this script again."
  exit 0
fi

if [ "${SKIP_BUILD:-0}" != 1 ]; then
  # ── 2. System packages ──────────────────────────────────────────────────────
  step "System packages"
  if command -v apt-get >/dev/null; then
    as_root apt-get update -qq
    as_root env DEBIAN_FRONTEND=noninteractive apt-get install -y -qq build-essential pkg-config libasound2-dev cmake curl ca-certificates gnupg python3 python3-venv python3-dev
  elif command -v dnf >/dev/null; then
    as_root dnf install -y -q gcc gcc-c++ make cmake pkgconf-pkg-config alsa-lib-devel curl ca-certificates python3 python3-devel
  else
    warn "No apt or dnf: install a C compiler, pkg-config, cmake, the ALSA headers, curl and python3 (with venv) yourself."
  fi

  # ── 2b. Node.js 22 (only to build the web app in web/app) ───────────────────
  node_major() { command -v node >/dev/null && node -p 'process.versions.node.split(".")[0]' 2>/dev/null || echo 0; }
  if [ -f "$REPO/web/app/package.json" ] && [ "$(node_major)" -lt 20 ]; then
    step "Node.js"
    if command -v apt-get >/dev/null; then
      distro="$(apt-cache policy nodejs 2>/dev/null | sed -n 's/^ *Candidate: *\([0-9]*\).*/\1/p')"
      if [ "${distro:-0}" -ge 20 ] 2>/dev/null; then
        as_root env DEBIAN_FRONTEND=noninteractive apt-get install -y -qq nodejs npm
      else
        curl -fsSL https://deb.nodesource.com/setup_22.x | as_root bash -
        as_root env DEBIAN_FRONTEND=noninteractive apt-get install -y -qq nodejs
      fi
    elif command -v dnf >/dev/null; then
      as_root dnf install -y -q nodejs npm
    fi
    [ "$(node_major)" -ge 20 ] || { echo "❌ The web app needs Node.js 20 or newer (22 recommended): install it, then run again."; exit 1; }
  fi

  # ── 3. Rust (the version in rust-toolchain.toml is picked up by itself) ─────
  step "Rust"
  if ! command -v cargo >/dev/null && [ ! -x "$HOME/.cargo/bin/cargo" ]; then
    curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal
  fi
  export PATH="$HOME/.cargo/bin:$PATH"
  cargo --version

  # ── 4. Build: the web app, then vesperd (web door + WebRTC calls + voice
  # isolation) and the portal. vesper-web embeds web/dist/index.html when it is
  # there (else the classic web/index.html), so the web app is built first.
  # The build fetches ONNX Runtime, CAM++, VoxLock and the filler embedder into
  # $MODELS (size + SHA-256 checked) and the binaries look there at run time.
  cd "$REPO"
  if [ -f web/app/package.json ]; then
    step "Building the web app"
    (cd web/app && npm ci --no-audit --no-fund && npm run build)
    [ -s web/dist/index.html ] || { echo "❌ npm run build did not write web/dist/index.html"; exit 1; }
  fi
  step "Building (the first build takes a while)"
  export VESPER_MODEL_CACHE_DIR="$MODELS"
  command -v sccache >/dev/null || export RUSTC_WRAPPER=""   # .cargo/config.toml asks for sccache; build without it
  cargo build --release --locked -p vesperd --no-default-features --features remote,webrtc-calls
  cargo build --release --locked -p vesper-portal
  install -d "$BIN"
  install -m 755 target/release/vesperd target/release/vesper-portal "$BIN/"
  echo "✅ Installed into $BIN"

  if [ "${CLEAN:-0}" = 1 ]; then
    step "Removing the build folder"
    cargo clean
  fi
fi

PORTAL="$BIN/vesper-portal"
[ -x "$PORTAL" ] || { echo "❌ Nothing installed yet: run without SKIP_BUILD=1."; exit 1; }

# ── 6. The first account (unless people sign up themselves) ─────────────────
if [ "${SIGNUP:-0}" != 1 ] && [ -z "$("$PORTAL" user list --home "$PORTAL_HOME")" ]; then
  step "The first account"
  if [ -n "${ADMIN_USER:-}" ]; then
    VESPER_PASSWORD="${ADMIN_PASSWORD:?set ADMIN_PASSWORD too}" "$PORTAL" user add "$ADMIN_USER" --home "$PORTAL_HOME"
  else
    read -rp "Gmail address: " name
    "$PORTAL" user add "$name" --home "$PORTAL_HOME"
  fi
fi

# ── 7. HTTPS through Caddy (with DOMAIN) ────────────────────────────────────
if [ -n "${DOMAIN:-}" ]; then
  LISTEN="${LISTEN:-127.0.0.1:8080}"
  step "HTTPS for $DOMAIN (Caddy)"
  if ! command -v caddy >/dev/null; then
    command -v apt-get >/dev/null || { echo "❌ Install Caddy yourself (https://caddyserver.com/docs/install), then run again."; exit 1; }
    as_root apt-get install -y -qq debian-keyring debian-archive-keyring apt-transport-https
    curl -1sLf 'https://dl.cloudsmith.io/public/caddy/stable/gpg.key' | as_root gpg --batch --yes --dearmor -o /usr/share/keyrings/caddy-stable-archive-keyring.gpg
    curl -1sLf 'https://dl.cloudsmith.io/public/caddy/stable/debian.deb.txt' | as_root tee /etc/apt/sources.list.d/caddy-stable.list >/dev/null
    as_root apt-get update -qq
    as_root apt-get install -y -qq caddy
  fi
  SITE="$(printf '%s {\n\treverse_proxy %s\n}\n' "$DOMAIN" "$LISTEN")"
  if grep -q "/usr/share/caddy" /etc/caddy/Caddyfile 2>/dev/null; then
    as_root cp /etc/caddy/Caddyfile /etc/caddy/Caddyfile.orig   # Caddy's welcome page: replaced
    echo "$SITE" | as_root tee /etc/caddy/Caddyfile >/dev/null
  elif ! grep -q "^$DOMAIN" /etc/caddy/Caddyfile 2>/dev/null; then
    printf '\n%s\n' "$SITE" | as_root tee -a /etc/caddy/Caddyfile >/dev/null   # other sites kept
  fi
  as_root systemctl reload caddy 2>/dev/null || as_root systemctl restart caddy
  URL="https://$DOMAIN"
else
  LISTEN="${LISTEN:-0.0.0.0:8080}"
  URL="http://<this server's address>:${LISTEN##*:}"
  warn "No DOMAIN: browsers give the mic only to HTTPS pages. Either run again with DOMAIN=your.domain,"
  warn "or tunnel from your computer: ssh -L 8080:localhost:${LISTEN##*:} <server>, then open http://localhost:8080"
fi

# ── 7b. WebRTC media (UDP): nothing is changed, only checked ─────────────────
if ! grep -Eq '^[[:space:]]*port_min[[:space:]]*=[[:space:]]*[1-9]' "$CONFIG"; then
  warn "WebRTC calls (audio over UDP): for a server behind a firewall or NAT, set in $CONFIG"
  warn "  [webrtc]  public_ip = \"<this server's public IP>\"  port_min = 40000  port_max = 40100"
  warn "and open that range, e.g. sudo ufw allow 40000:40100/udp (and in your cloud's firewall)."
  warn "Without it calls fall back to the WebSocket audio path."
fi

# ── 8. Run (restarted if it ever stops; Ctrl-c stops it for good) ────────────
SIGNUP_FLAG=(--max-signups "${MAX_SIGNUPS:-5}" --call-minutes-per-hour "${CALL_MINUTES_PER_HOUR:-5}" --admin "${ADMIN_EMAIL:-sagardeka2299@gmail.com}")
[ "${SIGNUP:-0}" = 1 ] && SIGNUP_FLAG+=(--signup)

# ── 8a. …or as a systemd service (SYSTEMD=1) ────────────────────────────────
if [ "${SYSTEMD:-0}" = 1 ]; then
  command -v systemctl >/dev/null || { echo "❌ SYSTEMD=1 needs systemd (systemctl)."; exit 1; }
  step "systemd service vesper-portal"
  sed_escape() { printf '%s' "$1" | sed -e 's/[\\&|]/\\&/g'; }
  flags=""
  for f in "${SIGNUP_FLAG[@]}"; do flags+=" \"${f//%/%%}\""; done   # systemd quoting; % is a specifier
  unit="$(sed \
    -e "s|@USER@|$(sed_escape "$(id -un)")|g" \
    -e "s|@GROUP@|$(sed_escape "$(id -gn)")|g" \
    -e "s|@VESPER_HOME@|$(sed_escape "$VESPER_HOME")|g" \
    -e "s|@BIN@|$(sed_escape "$BIN")|g" \
    -e "s|@PORTAL_HOME@|$(sed_escape "$PORTAL_HOME")|g" \
    -e "s|@CONFIG@|$(sed_escape "$CONFIG")|g" \
    -e "s|@LISTEN@|$(sed_escape "$LISTEN")|g" \
    -e "s|@FLAGS@|$(sed_escape "${flags# }")|g" \
    -e "s|@RUST_LOG@|$(sed_escape "${RUST_LOG:-info}")|g" \
    "$REPO/deploy/vesper-portal.service")"
  printf '%s\n' "$unit" | as_root tee /etc/systemd/system/vesper-portal.service >/dev/null
  as_root systemctl daemon-reload
  as_root systemctl enable vesper-portal >/dev/null 2>&1
  as_root systemctl restart vesper-portal
  sleep 2
  as_root systemctl --no-pager --lines=0 status vesper-portal || true
  step "VESPER is up: $URL   (log: $VESPER_HOME/portal.log; each user's: $PORTAL_HOME/users/<name>/vesperd.log)"
  echo "   systemctl status|restart|stop vesper-portal. Accounts: $PORTAL user add|passwd|remove <name> --home $PORTAL_HOME"
  exit 0
fi
trap 'echo; echo "Stopped."; exit 0' INT TERM
step "VESPER is up: $URL   (log: $VESPER_HOME/portal.log; each user's: $PORTAL_HOME/users/<name>/vesperd.log)"
echo "   Ctrl-b d leaves it running. Accounts: $PORTAL user add|passwd|remove <name> --home $PORTAL_HOME"
while true; do
  "$PORTAL" --listen "$LISTEN" --home "$PORTAL_HOME" --config "$CONFIG" --vesperd "$BIN/vesperd" "${SIGNUP_FLAG[@]}" 2>&1 | tee -a "$VESPER_HOME/portal.log" || true
  warn "The portal stopped; starting it again in 3 s (Ctrl-c to quit)."
  sleep 3
done
