#!/usr/bin/env bash
# VESPER on a Linux server, in one go: system packages, Rust, the build, the
# voice splitter model, the first account, HTTPS (optional), then run.
# Safe to run again: it skips what is done (run it again to update after a git pull).
#
#   tmux new -s vesper
#   ./deploy/setup-linux.sh        # 1st run: makes ~/vesper/config.toml and stops
#   nano ~/vesper/config.toml      # put your API keys in
#   ./deploy/setup-linux.sh        # builds, asks for the first account, runs
#   Ctrl-b d                       # leave it running; `tmux attach -t vesper` to come back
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
set -euo pipefail

REPO="$(cd "$(dirname "$0")/.." && pwd)"
VESPER_HOME="${VESPER_HOME:-$HOME/vesper}"
BIN="$VESPER_HOME/bin"
MODELS="$VESPER_HOME/models"
PORTAL_HOME="$VESPER_HOME/portal"
CONFIG="$VESPER_HOME/config.toml"
SPLIT_MODEL="$MODELS/convtasnet-libri3mix-16k.onnx"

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
    as_root env DEBIAN_FRONTEND=noninteractive apt-get install -y -qq build-essential pkg-config libasound2-dev curl ca-certificates gnupg python3 python3-venv python3-dev
  elif command -v dnf >/dev/null; then
    as_root dnf install -y -q gcc gcc-c++ make pkgconf-pkg-config alsa-lib-devel curl ca-certificates python3 python3-devel
  else
    warn "No apt or dnf: install a C compiler, pkg-config, the ALSA headers, curl and python3 (with venv) yourself."
  fi

  # ── 3. Rust (the version in rust-toolchain.toml is picked up by itself) ─────
  step "Rust"
  if ! command -v cargo >/dev/null && [ ! -x "$HOME/.cargo/bin/cargo" ]; then
    curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal
  fi
  export PATH="$HOME/.cargo/bin:$PATH"
  cargo --version

  # ── 4. Build: vesperd (web door + voice splitter) and the portal ───────────
  # The build fetches ONNX Runtime, CAM++ and the filler embedder into
  # $MODELS (size + SHA-256 checked) and the binaries look there at run time.
  step "Building (the first build takes a while)"
  export VESPER_MODEL_CACHE_DIR="$MODELS"
  command -v sccache >/dev/null || export RUSTC_WRAPPER=""   # .cargo/config.toml asks for sccache; build without it
  cd "$REPO"
  cargo build --release --locked -p vesperd --no-default-features --features remote,voice-split
  cargo build --release --locked -p vesper-portal
  install -d "$BIN"
  install -m 755 target/release/vesperd target/release/vesper-portal "$BIN/"
  echo "✅ Installed into $BIN"

  # ── 5. The voice splitter's model: made once with Python, whose tools ──────
  #       (PyTorch, ~1–2 GB) are deleted right after. Only the 20 MB .onnx stays.
  if [ ! -f "$SPLIT_MODEL" ]; then
    step "Voice splitter model (one time)"
    TOOLS="$(mktemp -d)"
    export_model() {
      python3 -m venv "$TOOLS/env"
      # torch and torchaudio together from the CPU index (a mismatched torchaudio does not load)
      "$TOOLS/env/bin/pip" install -q --no-cache-dir --index-url https://download.pytorch.org/whl/cpu torch torchaudio
      "$TOOLS/env/bin/pip" install -q --no-cache-dir asteroid onnx onnxruntime numpy requests huggingface_hub
      HF_HOME="$TOOLS/hf" TORCH_HOME="$TOOLS/torch" VESPER_MODEL_CACHE_DIR="$MODELS" "$TOOLS/env/bin/python" "$REPO/crates/vad-gate/export_convtasnet.py"
    }
    if export_model; then echo "✅ $SPLIT_MODEL"; else warn "The voice splitter model was not made: VESPER runs without splitting voices. Run this script again to retry."; fi
    rm -rf "$TOOLS"
  fi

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

# ── 8. Run (restarted if it ever stops; Ctrl-c stops it for good) ────────────
SIGNUP_FLAG=(--max-signups "${MAX_SIGNUPS:-5}" --call-minutes-per-hour "${CALL_MINUTES_PER_HOUR:-5}" --admin "${ADMIN_EMAIL:-sagardeka2299@gmail.com}")
[ "${SIGNUP:-0}" = 1 ] && SIGNUP_FLAG+=(--signup)
trap 'echo; echo "Stopped."; exit 0' INT TERM
step "VESPER is up: $URL   (log: $VESPER_HOME/portal.log; each user's: $PORTAL_HOME/users/<name>/vesperd.log)"
echo "   Ctrl-b d leaves it running. Accounts: $PORTAL user add|passwd|remove <name> --home $PORTAL_HOME"
while true; do
  "$PORTAL" --listen "$LISTEN" --home "$PORTAL_HOME" --config "$CONFIG" --vesperd "$BIN/vesperd" "${SIGNUP_FLAG[@]}" 2>&1 | tee -a "$VESPER_HOME/portal.log" || true
  warn "The portal stopped; starting it again in 3 s (Ctrl-c to quit)."
  sleep 3
done
