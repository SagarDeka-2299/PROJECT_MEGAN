#!/usr/bin/env bash
# VESPER's container entrypoint (run under tini). Everything persistent is in /data:
#
#   /data/config.toml     the config (API keys). Made from the example on the first run.
#   /data/portal/         portal mode: accounts (auth.sqlite) and every user's folder
#   /data/vesperd/        single mode: vesperd's history, recordings, voice, …
#
# Modes (VESPER_MODE):
#   portal (default)  vesper-portal on 0.0.0.0:8080: sign-in, one vesperd per signed-in user.
#                     VESPER_PORTAL_* variables are honoured (LISTEN, HOME, CONFIG, VESPERD,
#                     SIGNUP, MAX_SIGNUPS, CALL_MINUTES_PER_HOUR, ADMIN, IDLE_MINUTES). The first account is
#                     made when ADMIN_USER + ADMIN_PASSWORD are set and there is none yet.
#   single            one vesperd, no accounts (VESPER_CONFIG=/data/config.toml,
#                     VESPER_SOCKET=/data/vesperd/vesperd.sock). Set in config.toml:
#                     [remote] listen = "0.0.0.0:7878" and control = true (no auth: trusted networks only).
#
# Arguments: none or flags (-…) run the service with those extra flags; `healthcheck`
# probes /healthz (the image's HEALTHCHECK); anything else is run as a command, e.g.
#   docker compose exec vesper vesper-portal user add you@gmail.com
set -euo pipefail

DATA=/data
EXAMPLE=/opt/vesper/config.example.toml
MODE="${VESPER_MODE:-portal}"
case "$MODE" in
  portal) CONFIG="${VESPER_PORTAL_CONFIG:-$DATA/config.toml}" ;;
  single) CONFIG="${VESPER_CONFIG:-$DATA/config.toml}" ;;
  *) echo "[vesper] ❌ VESPER_MODE must be portal or single (got: $MODE)" >&2; exit 64 ;;
esac

log() { printf '[vesper] %s\n' "$*" >&2; }

# `listen` of the config's [remote] section ("" when unset).
remote_listen() {
  [ -f "$CONFIG" ] || return 0
  sed -n '/^\[remote\]/,/^\[/{s/^[[:space:]]*listen[[:space:]]*=[[:space:]]*"\([^"]*\)".*/\1/p}' "$CONFIG" | head -n 1
}

# http://<host>:<port>/healthz for a listen address (a wildcard host → loopback).
health_url() {
  local host="${1%:*}" port="${1##*:}"
  case "$host" in "" | 0.0.0.0 | "[::]" | "::") host=127.0.0.1 ;; esac
  printf 'http://%s:%s/healthz' "$host" "$port"
}

if [ "${1:-}" = healthcheck ]; then
  if [ -n "${VESPER_HEALTH_URL:-}" ]; then
    url="$VESPER_HEALTH_URL"
  elif [ "$MODE" = single ]; then
    listen="$(remote_listen)"
    url="$(health_url "${listen:-0.0.0.0:7878}")"
  else
    url="$(health_url "${VESPER_PORTAL_LISTEN:-0.0.0.0:8080}")"
  fi
  exec curl -fsS -o /dev/null --max-time 4 "$url"
fi

# Any other command (vesper-portal user …, vesperd --check-config, sh): run it as is.
case "${1:-}" in
  "" | -*) ;;
  *) exec "$@" ;;
esac

# ── The data volume and the config ───────────────────────────────────────────
if ! { mkdir -p "$DATA" && touch "$DATA/.vesper-write-test" && rm -f "$DATA/.vesper-write-test"; } 2>/dev/null; then
  log "❌ $DATA is not writable by uid $(id -u). With a bind mount: sudo chown -R $(id -u):$(id -g) <host folder>"
  exit 1
fi
if [ ! -f "$CONFIG" ]; then
  install -m 600 "$EXAMPLE" "$CONFIG"
  log "✅ Made $CONFIG from config.example.toml."
  log "   Put your API keys in it (the [providers.*] sections), e.g. from the host:"
  log "     docker compose exec -T vesper cat $CONFIG > config.toml   # edit it, then:"
  log "     docker compose exec -T vesper sh -c 'cat > $CONFIG' < config.toml && docker compose restart vesper"
fi
if ! grep -Eq '^[[:space:]]*api_key[[:space:]]*=[[:space:]]*"[^"]+"' "$CONFIG"; then
  log "⚠️  No API key in $CONFIG yet: calls will fail until you add one (see above)."
fi

# ── single: one vesperd, no accounts ─────────────────────────────────────────
if [ "$MODE" = single ]; then
  export VESPER_CONFIG="$CONFIG"
  export VESPER_SOCKET="${VESPER_SOCKET:-$DATA/vesperd/vesperd.sock}"
  mkdir -p "$(dirname "$VESPER_SOCKET")"
  listen="$(remote_listen)"
  case "$listen" in
    "") log "⚠️  [remote] listen is empty in $CONFIG: set listen = \"0.0.0.0:7878\" and control = true, or the web app cannot connect." ;;
    127.* | localhost:* | "[::1]:"*) log "⚠️  [remote] listen = \"$listen\" is only reachable inside the container: use 0.0.0.0:<port>." ;;
  esac
  log "▶ vesperd (single user), config $VESPER_CONFIG"
  exec vesperd "$@"
fi

# ── portal: accounts, one vesperd per signed-in user ─────────────────────────
LISTEN="${VESPER_PORTAL_LISTEN:-0.0.0.0:8080}"
PORTAL_HOME="${VESPER_PORTAL_HOME:-$DATA/portal}"
VESPERD="${VESPER_PORTAL_VESPERD:-/opt/vesper/bin/vesperd}"
mkdir -p "$PORTAL_HOME"

if [ -z "$(vesper-portal user list --home "$PORTAL_HOME")" ]; then
  if [ -n "${ADMIN_USER:-}" ]; then
    if [ -z "${ADMIN_PASSWORD:-}" ]; then
      log "❌ ADMIN_USER is set: set ADMIN_PASSWORD too."
      exit 64
    fi
    VESPER_PASSWORD="$ADMIN_PASSWORD" vesper-portal user add "$ADMIN_USER" --home "$PORTAL_HOME"
  elif [ "${VESPER_PORTAL_SIGNUP:-0}" != 1 ] && [ "${VESPER_PORTAL_SIGNUP:-}" != true ]; then
    log "⚠️  No accounts yet. Make one: docker compose exec vesper vesper-portal user add you@gmail.com"
    log "   (or set ADMIN_USER and ADMIN_PASSWORD, or VESPER_PORTAL_SIGNUP=1)"
  fi
fi
# The password stays out of the portal's (and every vesperd's) environment.
unset ADMIN_PASSWORD VESPER_PASSWORD

log "▶ vesper-portal on $LISTEN (home $PORTAL_HOME)"
exec vesper-portal --listen "$LISTEN" --home "$PORTAL_HOME" --config "$CONFIG" --vesperd "$VESPERD" "$@"
