#!/usr/bin/env bash
# YouTube Watchtower — one-command runner.
#
# Bootstraps whatever is missing (venv, Python deps, .env, UI build, schema)
# and starts the API + built React UI on one port. Idempotent: run it again
# after pulling changes and it only does what is missing.
#
#   ./run.sh                 # bootstrap + serve on http://127.0.0.1:8000
#   PORT=8080 ./run.sh       # different port
#   ./run.sh --rebuild       # force a UI rebuild first
#   ./run.sh --no-install    # never touch pip/npm (offline, already set up)
#   ./run.sh --dev           # API only; run `make dev-ui` separately for HMR
#
# Everything it would run by hand is in README.md / Makefile.

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$ROOT"

HOST="${HOST:-127.0.0.1}"
PORT="${PORT:-8000}"
PY="${PYTHON:-python3}"
VENV="$ROOT/.venv"
VPY="$VENV/bin/python"
REBUILD=0
NO_INSTALL=0
DEV=0

usage() {
  sed -n '2,15p' "$0" | sed 's/^# \{0,1\}//'
}

for arg in "$@"; do
  case "$arg" in
    --rebuild) REBUILD=1 ;;
    --no-install) NO_INSTALL=1 ;;
    --dev) DEV=1 ;;
    -h|--help) usage; exit 0 ;;
    *) echo "run.sh: unknown argument: $arg (try --help)" >&2; exit 2 ;;
  esac
done

say()  { printf '\033[36m==>\033[0m %s\n' "$*"; }
warn() { printf '\033[33m==>\033[0m %s\n' "$*" >&2; }
die()  { printf '\033[31m==>\033[0m %s\n' "$*" >&2; exit 1; }

# --- 1. environment ---------------------------------------------------------

if [ ! -f .env ]; then
  if [ -f .env.example ]; then
    cp .env.example .env
    say "created .env from .env.example"
  fi
fi

# --- 2. video toolchain -----------------------------------------------------

command -v "$PY" >/dev/null 2>&1 || die "python3 not found (set PYTHON=/path/to/python3)"
"$PY" -c 'import sys; raise SystemExit(0 if sys.version_info >= (3, 11) else 1)' \
  || die "Python 3.11+ required, found $("$PY" --version 2>&1)"

if [ ! -x "$VPY" ]; then
  [ "$NO_INSTALL" = 1 ] && die ".venv missing and --no-install was given"
  say "creating .venv"
  "$PY" -m venv "$VENV"
  "$VENV/bin/python" -m pip install --quiet --upgrade pip
fi

if ! "$VPY" -c 'import app.api.main' >/dev/null 2>&1; then
  [ "$NO_INSTALL" = 1 ] && die "Python deps missing and --no-install was given (run: make venv)"
  say "installing Python deps (editable, core + dev)"
  "$VPY" -m pip install --quiet -e ".[dev]"
fi

# --- 3. UI ------------------------------------------------------------------

if [ "$DEV" = 0 ]; then
  need_ui=0
  if [ ! -f frontend/dist/index.html ]; then
    need_ui=1
  elif [ "$REBUILD" = 1 ]; then
    need_ui=1
  elif find frontend/src frontend/index.html frontend/vite.config.ts frontend/package.json \
         -newer frontend/dist/index.html -print -quit 2>/dev/null | grep -q .; then
    need_ui=1
  fi

  if [ "$need_ui" = 1 ]; then
    command -v npm >/dev/null 2>&1 || die "npm not found (install Node 18+ to build the UI, or use --dev)"
    if [ ! -d frontend/node_modules ]; then
      [ "$NO_INSTALL" = 1 ] && die "frontend/node_modules missing and --no-install was given"
      say "installing UI deps"
      (cd frontend && npm install --no-fund --no-audit --loglevel=error)
    fi
    say "building UI"
    (cd frontend && npm run build --silent)
  else
    say "UI up to date (use --rebuild to force)"
  fi
else
  say "--dev: skipping UI build; serving API only"
fi

# --- 4. database ------------------------------------------------------------

say "applying SQLite schema (idempotent)"
if ! init_out="$("$VPY" -m app.cli init-db 2>&1)"; then
  printf '%s\n' "$init_out" >&2
  die "schema init failed"
fi

# --- 5. serve ---------------------------------------------------------------

# Fail early with a clear message instead of uvicorn's ASGI traceback.
if "$VPY" - "$HOST" "$PORT" <<'PY' 2>/dev/null
import socket, sys
host, port = sys.argv[1], int(sys.argv[2])
family = socket.AF_INET6 if ":" in host else socket.AF_INET
with socket.socket(family) as sock:
    sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    sock.bind((host, port))
PY
then
  :
else
  die "port $PORT on $HOST is already in use — set PORT=... or stop the other process"
fi

if [ "$DEV" = 1 ]; then
  echo
  say "API:      http://$HOST:$PORT/api/docs"
  say "UI:       run 'make dev-ui' in another terminal → http://localhost:5173"
else
  echo
  say "Watchtower: http://$HOST:$PORT"
  say "API docs:   http://$HOST:$PORT/api/docs"
fi
say "db: $(grep -E '^WATCHTOWER_DB_PATH=' .env 2>/dev/null | cut -d= -f2- || echo data/watchtower.db)"
say "Ctrl-C to stop."
echo

exec "$VPY" -m uvicorn app.api.main:app --host "$HOST" --port "$PORT"
