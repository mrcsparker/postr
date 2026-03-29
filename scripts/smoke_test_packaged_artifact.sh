#!/usr/bin/env bash
set -euo pipefail

usage() {
  cat <<'EOF'
Usage: smoke_test_packaged_artifact.sh --package-root PATH --pg-config PATH

Install a packaged `postr` artifact into the PostgreSQL installation pointed to
by `pg_config`, start a temporary cluster, create the extension, and verify a
small native `LANGUAGE ruby` function.
EOF
}

PACKAGE_ROOT=""
PG_CONFIG=""

while (($# > 0)); do
  case "$1" in
    --package-root)
      PACKAGE_ROOT="${2:-}"
      shift 2
      ;;
    --pg-config)
      PG_CONFIG="${2:-}"
      shift 2
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      printf 'unknown argument: %s\n' "$1" >&2
      usage >&2
      exit 1
      ;;
  esac
done

if [[ -z "$PACKAGE_ROOT" || -z "$PG_CONFIG" ]]; then
  usage >&2
  exit 1
fi

if [[ ! -d "$PACKAGE_ROOT" ]]; then
  printf 'package root does not exist: %s\n' "$PACKAGE_ROOT" >&2
  exit 1
fi

if [[ ! -x "$PG_CONFIG" ]]; then
  printf 'pg_config is not executable: %s\n' "$PG_CONFIG" >&2
  exit 1
fi

find_one() {
  local pattern="$1"
  find "$PACKAGE_ROOT" -type f -path "$pattern" -print -quit
}

CONTROL_FILE="$(find_one '*/share/postgresql/extension/postr.control')"
SQL_DIR="$(dirname "$CONTROL_FILE")"
PKGLIB_FILE="$(find_one '*/lib/postgresql/postr.*')"

if [[ -z "$CONTROL_FILE" || ! -f "$CONTROL_FILE" ]]; then
  printf 'could not find postr.control under package root %s\n' "$PACKAGE_ROOT" >&2
  exit 1
fi

if [[ -z "$PKGLIB_FILE" || ! -f "$PKGLIB_FILE" ]]; then
  printf 'could not find packaged postr shared library under %s\n' "$PACKAGE_ROOT" >&2
  exit 1
fi

BINDIR="$("$PG_CONFIG" --bindir)"
EXTENSION_DIR="$("$PG_CONFIG" --sharedir)/extension"
PKGLIB_DIR="$("$PG_CONFIG" --pkglibdir)"

run_install() {
  if [[ -w "$EXTENSION_DIR" && -w "$PKGLIB_DIR" ]]; then
    "$@"
  elif command -v sudo >/dev/null 2>&1; then
    sudo "$@"
  else
    printf 'need write access to %s and %s\n' "$EXTENSION_DIR" "$PKGLIB_DIR" >&2
    exit 1
  fi
}

copy_package_artifact() {
  run_install install -d "$EXTENSION_DIR" "$PKGLIB_DIR"
  run_install install -m 0644 "$CONTROL_FILE" "$EXTENSION_DIR/postr.control"

  while IFS= read -r sql_file; do
    run_install install -m 0644 "$sql_file" "$EXTENSION_DIR/$(basename "$sql_file")"
  done < <(find "$SQL_DIR" -maxdepth 1 -type f -name 'postr--*.sql' | sort)

  run_install install -m 0755 "$PKGLIB_FILE" "$PKGLIB_DIR/$(basename "$PKGLIB_FILE")"
}

pick_port() {
  ruby -rsocket -e 'server = TCPServer.new("127.0.0.1", 0); puts server.addr[1]; server.close'
}

TEMP_ROOT="$(mktemp -d "${TMPDIR:-/tmp}/postr-package-smoke.XXXXXX")"
DATA_DIR="$TEMP_ROOT/data"
LOG_FILE="$TEMP_ROOT/postgres.log"
PORT="${POSTR_PACKAGE_SMOKE_PORT:-$(pick_port)}"
PG_CTL=("$BINDIR/pg_ctl" -D "$DATA_DIR")
PSQL_BASE=("$BINDIR/psql" -h 127.0.0.1 -p "$PORT" -U postgres -v ON_ERROR_STOP=1)
CREATEDB=("$BINDIR/createdb" -h 127.0.0.1 -p "$PORT" -U postgres)
DB_NAME="postr_package_smoke"

cleanup() {
  if [[ -d "$DATA_DIR" ]]; then
    "${PG_CTL[@]}" -m fast stop >/dev/null 2>&1 || true
  fi
  rm -rf "$TEMP_ROOT"
}

trap cleanup EXIT

copy_package_artifact

"$BINDIR/initdb" \
  -D "$DATA_DIR" \
  -U postgres \
  -A trust \
  --no-instructions \
  --encoding=UTF8 \
  --locale=C >/dev/null

"${PG_CTL[@]}" -l "$LOG_FILE" -o "-p $PORT -c listen_addresses=127.0.0.1" start >/dev/null

"${CREATEDB[@]}" "$DB_NAME"

"${PSQL_BASE[@]}" -d "$DB_NAME" <<'SQL' >/dev/null
CREATE EXTENSION postr;
CREATE FUNCTION public.package_smoke(name text)
RETURNS text
LANGUAGE ruby
AS $ruby$
  def call(name:)
    Postr.value("SELECT 'hello, ' || $1", name)
  end
$ruby$;
SQL

RESULT="$("${PSQL_BASE[@]}" -d "$DB_NAME" -Atqc "SELECT public.package_smoke('Ada')")"

if [[ "$RESULT" != "hello, Ada" ]]; then
  printf 'packaged artifact smoke test returned %s, expected hello, Ada\n' "$RESULT" >&2
  printf 'postgres log:\n' >&2
  cat "$LOG_FILE" >&2
  exit 1
fi

printf 'Packaged artifact smoke test passed against %s\n' "$PG_CONFIG"
