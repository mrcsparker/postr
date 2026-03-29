# Local Docker Benchmark Baseline

- Date: 2026-03-28 19:58:38 CDT
- Image: `postr-local-bench`
- Container CPU limit: `1`
- Container CPU set: `0`
- Mode: `prepared`
- Clients: `1`
- Jobs: `1`
- Duration per run: `5` seconds
- Warmup runs: `2`
- Measured runs: `5`
- Scope: machine-local only; do not treat this as a cross-machine project baseline

## Identity

== identity / sql ==
summary: mean_tps=114721.58 median_tps=100183.41 min_tps=92424.81 max_tps=174303.11 runs=5
== identity / plpgsql ==
summary: mean_tps=88389.00 median_tps=85155.57 min_tps=66390.28 max_tps=115147.87 runs=5
== identity / ruby ==
summary: mean_tps=131387.44 median_tps=126853.21 min_tps=92595.23 max_tps=170072.09 runs=5

## Text Pipeline

== text pipeline / sql ==
summary: mean_tps=178641.65 median_tps=153547.86 min_tps=130325.47 max_tps=242258.81 runs=5
== text pipeline / plpgsql ==
summary: mean_tps=211929.27 median_tps=179151.85 min_tps=119048.71 max_tps=314947.96 runs=5
== text pipeline / ruby ==
summary: mean_tps=319880.31 median_tps=318287.28 min_tps=309942.46 max_tps=332673.79 runs=5

## JSON Project

== json project / sql ==
summary: mean_tps=96860.33 median_tps=97165.24 min_tps=95738.97 max_tps=97347.47 runs=5
== json project / plpgsql ==
summary: mean_tps=108424.32 median_tps=104679.86 min_tps=92610.43 max_tps=133104.62 runs=5
== json project / ruby ==
summary: mean_tps=17360.14 median_tps=17445.76 min_tps=16754.03 max_tps=17692.20 runs=5

## Array Reduce

== array reduce / sql ==
summary: mean_tps=293185.59 median_tps=294618.03 min_tps=280626.83 max_tps=299308.54 runs=5
== array reduce / plpgsql ==
summary: mean_tps=228449.48 median_tps=269365.23 min_tps=90838.23 max_tps=293752.98 runs=5
== array reduce / ruby ==
summary: mean_tps=249859.65 median_tps=255160.42 min_tps=210818.01 max_tps=269215.27 runs=5

