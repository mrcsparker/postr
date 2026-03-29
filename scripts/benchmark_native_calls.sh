#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"
BENCH_DIR="${REPO_ROOT}/bench"

: "${DATABASE_URL:=postgresql://postgres:postgres@localhost:5432/postr}"
: "${PGUSER:=postgres}"
: "${PGDATABASE:=postr}"
: "${CLIENTS:=1}"
: "${JOBS:=${CLIENTS}}"
: "${DURATION:=15}"
: "${RUNS:=1}"
: "${WARMUP_RUNS:=1}"
: "${MODE:=prepared}"
: "${WORKLOAD:=all}"
: "${SCENARIO:=all}"
: "${BENCH_CONTAINER:=}"

ensure_command() {
  local command_name="$1"
  if ! command -v "${command_name}" >/dev/null 2>&1; then
    echo "missing required command: ${command_name}" >&2
    exit 1
  fi
}

ensure_positive_integer() {
  local label="$1"
  local value="$2"

  if [[ ! "${value}" =~ ^[1-9][0-9]*$ ]]; then
    echo "${label} must be a positive integer, got: ${value}" >&2
    exit 1
  fi
}

prepare_docker_bench_dir() {
  docker exec "${BENCH_CONTAINER}" rm -rf /tmp/postr-bench
  docker exec "${BENCH_CONTAINER}" mkdir -p /tmp/postr-bench
  docker cp "${BENCH_DIR}/." "${BENCH_CONTAINER}:/tmp/postr-bench"
}

run_psql() {
  if [[ -n "${BENCH_CONTAINER}" ]]; then
    docker exec \
      -e PGUSER="${PGUSER}" \
      -e PGDATABASE="${PGDATABASE}" \
      "${BENCH_CONTAINER}" \
      psql \
      -v ON_ERROR_STOP=1 \
      "$@"
    return
  fi

  psql "${DATABASE_URL}" -v ON_ERROR_STOP=1 "$@"
}

run_pgbench() {
  local script_name="$1"

  if [[ -n "${BENCH_CONTAINER}" ]]; then
    docker exec \
      -e PGUSER="${PGUSER}" \
      -e PGDATABASE="${PGDATABASE}" \
      "${BENCH_CONTAINER}" \
      pgbench \
      -n \
      -M "${MODE}" \
      -c "${CLIENTS}" \
      -j "${JOBS}" \
      -T "${DURATION}" \
      -f "/tmp/postr-bench/${script_name}"
    return
  fi

  pgbench \
    "${DATABASE_URL}" \
    -n \
    -M "${MODE}" \
    -c "${CLIENTS}" \
    -j "${JOBS}" \
    -T "${DURATION}" \
    -f "${BENCH_DIR}/${script_name}"
}

extract_tps() {
  awk '/^tps = / { print $3; exit }'
}

summarize_tps() {
  ruby -e '
    values = STDIN.read.split.map(&:to_f).sort
    abort("no benchmark results") if values.empty?

    sum = values.sum
    median =
      if values.length.odd?
        values[values.length / 2]
      else
        middle = values.length / 2
        (values[middle - 1] + values[middle]) / 2.0
      end

    puts format(
      "summary: mean_tps=%.2f median_tps=%.2f min_tps=%.2f max_tps=%.2f runs=%d",
      sum / values.length,
      median,
      values.first,
      values.last,
      values.length
    )
  '
}

warm_workload() {
  local script_name="$1"
  local iteration

  for ((iteration = 1; iteration <= WARMUP_RUNS; iteration += 1)); do
    run_pgbench "${script_name}" >/dev/null
  done
}

run_workload() {
  local label="$1"
  local script_name="$2"
  local iteration
  local output
  local tps
  local -a tps_values=()

  echo "== ${label} =="
  warm_workload "${script_name}"

  for ((iteration = 1; iteration <= RUNS; iteration += 1)); do
    echo "-- run ${iteration}/${RUNS} --"
    output="$(run_pgbench "${script_name}")"
    printf '%s\n' "${output}"
    echo
    tps="$(printf '%s\n' "${output}" | extract_tps)"
    tps_values+=("${tps}")
  done

  printf '%s\n' "${tps_values[@]}" | summarize_tps
  echo
}

run_scenario() {
  local label_prefix="$1"
  local suffix="$2"

  case "${WORKLOAD}" in
    all)
      run_workload "${label_prefix} / sql" "sql_${suffix}.pgbench.sql"
      run_workload "${label_prefix} / plpgsql" "plpgsql_${suffix}.pgbench.sql"
      run_workload "${label_prefix} / ruby" "ruby_${suffix}.pgbench.sql"
      ;;
    sql)
      run_workload "${label_prefix} / sql" "sql_${suffix}.pgbench.sql"
      ;;
    plpgsql)
      run_workload "${label_prefix} / plpgsql" "plpgsql_${suffix}.pgbench.sql"
      ;;
    ruby)
      run_workload "${label_prefix} / ruby" "ruby_${suffix}.pgbench.sql"
      ;;
  esac
}

case "${WORKLOAD}" in
  all|sql|plpgsql|ruby)
    ;;
  *)
    echo "unsupported WORKLOAD=${WORKLOAD}; expected one of: all, sql, plpgsql, ruby" >&2
    exit 1
    ;;
esac

case "${SCENARIO}" in
  all|identity|text|json|array)
    ;;
  *)
    echo "unsupported SCENARIO=${SCENARIO}; expected one of: all, identity, text, json, array" >&2
    exit 1
    ;;
esac

ensure_positive_integer CLIENTS "${CLIENTS}"
ensure_positive_integer JOBS "${JOBS}"
ensure_positive_integer DURATION "${DURATION}"
ensure_positive_integer RUNS "${RUNS}"

if [[ ! "${WARMUP_RUNS}" =~ ^[0-9]+$ ]]; then
  echo "WARMUP_RUNS must be a non-negative integer, got: ${WARMUP_RUNS}" >&2
  exit 1
fi

if [[ -n "${BENCH_CONTAINER}" ]]; then
  ensure_command docker
  prepare_docker_bench_dir
  run_psql -f /tmp/postr-bench/setup.sql >/dev/null
  run_psql -c "SELECT public.postr_bench_ruby_identity('warmup')" >/dev/null
else
  ensure_command psql
  ensure_command pgbench
  run_psql -f "${BENCH_DIR}/setup.sql" >/dev/null
  run_psql -c "SELECT public.postr_bench_ruby_identity('warmup')" >/dev/null
fi

case "${SCENARIO}" in
  all)
    run_scenario "identity" "identity"
    run_scenario "text pipeline" "text_pipeline"
    run_scenario "json project" "json_project"
    run_scenario "array reduce" "array_reduce"
    ;;
  identity)
    run_scenario "identity" "identity"
    ;;
  text)
    run_scenario "text pipeline" "text_pipeline"
    ;;
  json)
    run_scenario "json project" "json_project"
    ;;
  array)
    run_scenario "array reduce" "array_reduce"
    ;;
esac
