# Benchmark Methodology

Use this benchmark harness to compare the native Ruby call path against the SQL and `plpgsql` baselines without turning a one-off smoke run into a fake performance claim.

The harness supports four scenarios:

- `identity`: isolates call overhead
- `text`: exercises Ruby string work
- `json`: exercises native `jsonb` to Ruby `Hash` / `Array` mapping
- `array`: exercises PostgreSQL array mapping and Ruby reduction work

## Standard baseline

1. Build a release artifact, not a debug build.
2. Run on a quiet machine and keep the hardware, PostgreSQL version, Ruby version, and benchmark mode fixed across comparisons.
3. Warm the benchmark first so the compiled Ruby callable cache and runtime policy path are already hot.
4. Compare medians across repeated runs instead of trusting a single TPS line.

The standard local Docker baseline is:

```bash
docker build -f Dockerfile.local -t postr-local .
docker run --rm \
  --name postr-local \
  -e POSTGRES_PASSWORD=postgres \
  -e POSTGRES_DB=postr \
  -p 5432:5432 \
  postr-local

BENCH_CONTAINER=postr-local \
PGDATABASE=postr \
MODE=prepared \
CLIENTS=1 \
JOBS=1 \
WARMUP_RUNS=2 \
RUNS=5 \
DURATION=10 \
WORKLOAD=all \
SCENARIO=all \
./scripts/benchmark_native_calls.sh
```

If you want to record a pinned machine-local snapshot instead of reading terminal output by hand, use:

```bash
./scripts/capture_local_benchmark_baseline.sh
```

That wrapper starts a single-CPU local Docker container, runs all scenarios sequentially, and writes a Markdown artifact under [bench/results](results).

Why this shape:

- `MODE=prepared` removes parse noise and makes the function-call overhead easier to compare.
- `CLIENTS=1` and `JOBS=1` are the cleanest first pass for backend-local hot-path work.
- `WARMUP_RUNS=2` ensures the Ruby callable cache and GUC policy fast path are already active.
- `RUNS=5` gives a stable enough median for local optimization work without turning the loop into a long soak test.
- `SCENARIO=all` forces the benchmark loop to cover both identity overhead and representative Ruby-heavy work.

## What to compare

Use the three built-in helpers from [setup.sql](setup.sql):

- `public.postr_bench_sql_identity(text)`
- `public.postr_bench_plpgsql_identity(text)`
- `public.postr_bench_ruby_identity(text)`

The same pattern also exists for `text_pipeline`, `json_project`, and `array_reduce`.

The SQL baseline tells you the floor, `plpgsql` gives you an in-database procedural baseline, and native Ruby shows the extra overhead of the embedded runtime and type mapping.

## How to use results

- Compare the `median_tps` summary, not the fastest single run.
- Re-run the same command before and after a change on the same machine.
- Treat local Docker numbers as development guidance, not release claims.
- Only optimize a path after the repeated benchmark points at it.
- Use `SCENARIO=identity` for dispatch-path work and `SCENARIO=text|json|array` when the change touches Ruby execution or type mapping.
- If a pinned single-CPU local run still swings widely between runs, the hardware is still too noisy for a project baseline.

## Profiling rule

If the Ruby identity benchmark is still slower after a runtime change, inspect the native call path before adding more caching. The next optimization should be justified by measured overhead, not by suspicion.
