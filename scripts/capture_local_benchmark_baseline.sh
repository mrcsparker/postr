#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"
RESULTS_DIR="${REPO_ROOT}/bench/results"

: "${IMAGE:=postr-local-bench}"
: "${CONTAINER_NAME:=postr-bench-baseline}"
: "${PORT:=55434}"
: "${POSTGRES_DB:=postr}"
: "${POSTGRES_PASSWORD:=postgres}"
: "${CLIENTS:=1}"
: "${JOBS:=1}"
: "${DURATION:=5}"
: "${RUNS:=5}"
: "${WARMUP_RUNS:=2}"
: "${MODE:=prepared}"
: "${CPU_LIMIT:=1}"
: "${CPUSET:=0}"
: "${OUTPUT_FILE:=${RESULTS_DIR}/local-docker-$(date +%F).md}"

ensure_command() {
  local command_name="$1"
  if ! command -v "${command_name}" >/dev/null 2>&1; then
    echo "missing required command: ${command_name}" >&2
    exit 1
  fi
}

wait_for_postgres() {
  local attempts=0
  until docker exec "${CONTAINER_NAME}" pg_isready -U postgres -d "${POSTGRES_DB}" >/dev/null 2>&1; do
    attempts=$((attempts + 1))
    if [[ "${attempts}" -ge 60 ]]; then
      echo "PostgreSQL did not become ready in time" >&2
      exit 1
    fi
    sleep 1
  done
}

cleanup() {
  docker stop "${CONTAINER_NAME}" >/dev/null 2>&1 || true
}

capture_scenario() {
  local scenario="$1"
  local label="$2"

  printf '## %s\n\n' "${label}" >>"${OUTPUT_FILE}"
  local output
  output="$(
    env \
      BENCH_CONTAINER="${CONTAINER_NAME}" \
      PGDATABASE="${POSTGRES_DB}" \
      MODE="${MODE}" \
      CLIENTS="${CLIENTS}" \
      JOBS="${JOBS}" \
      DURATION="${DURATION}" \
      RUNS="${RUNS}" \
      WARMUP_RUNS="${WARMUP_RUNS}" \
      WORKLOAD=all \
      SCENARIO="${scenario}" \
      "${REPO_ROOT}/scripts/benchmark_native_calls.sh"
  )"
  printf '%s\n' "${output}" | awk '/^== / || /^summary:/' >>"${OUTPUT_FILE}"
  printf '\n' >>"${OUTPUT_FILE}"
}

ensure_command docker

mkdir -p "${RESULTS_DIR}"
rm -f "${OUTPUT_FILE}"

trap cleanup EXIT

docker rm -f "${CONTAINER_NAME}" >/dev/null 2>&1 || true
docker run -d --rm \
  --name "${CONTAINER_NAME}" \
  --cpus="${CPU_LIMIT}" \
  --cpuset-cpus="${CPUSET}" \
  -e POSTGRES_PASSWORD="${POSTGRES_PASSWORD}" \
  -e POSTGRES_DB="${POSTGRES_DB}" \
  -p "${PORT}:5432" \
  "${IMAGE}" >/dev/null

wait_for_postgres

cat >"${OUTPUT_FILE}" <<EOF
# Local Docker Benchmark Baseline

- Date: $(date '+%Y-%m-%d %H:%M:%S %Z')
- Image: \`${IMAGE}\`
- Container CPU limit: \`${CPU_LIMIT}\`
- Container CPU set: \`${CPUSET}\`
- Mode: \`${MODE}\`
- Clients: \`${CLIENTS}\`
- Jobs: \`${JOBS}\`
- Duration per run: \`${DURATION}\` seconds
- Warmup runs: \`${WARMUP_RUNS}\`
- Measured runs: \`${RUNS}\`
- Scope: machine-local only; do not treat this as a cross-machine project baseline

EOF

capture_scenario identity "Identity"
capture_scenario text "Text Pipeline"
capture_scenario json "JSON Project"
capture_scenario array "Array Reduce"

printf 'Wrote %s\n' "${OUTPUT_FILE}"
