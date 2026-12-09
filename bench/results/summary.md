# Benchmark results

Every cell is the median of 5 runs of 30 seconds each (after a 10-second warm-up), with the minimum
and maximum requests per second. Latencies are exact percentiles of every request (`hey -o csv`).
`max` is as many requests as 50 connections can make; `rate` is a fixed number of requests per
second (w1 400, w2 250, w3 250, w4 20 with 10 connections). `peak MiB` is the highest memory of the
container and `CPU %` its mean (100 is one core; the containers have no CPU limit and share the Docker VM's 4 CPUs). Variants other than `default` are Rust
with one setting changed; `ablation` is a throwaway build without the request-id, trace and metrics
layers (not in this repository); `bracket` is `default` measured again after `ablation`.
Raw files are not committed. How it was made: `bench/README.md`.

| service | variant | workload | mode | runs | req/s (median) | req/s (min-max) | p50 ms | p95 ms | p99 ms | not 2xx | peak MiB | CPU % |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| go | default | w1 | max | 5 | 827 | 691-853 | 3.80 | 305.70 | 478.20 | 0 | 12 | 71 |
| go | default | w1 | rate | 5 | 377 | 364-388 | 31.60 | 215.80 | 411.40 | 0 | 12 | 84 |
| go | default | w2 | max | 5 | 499 | 349-563 | 78.80 | 291.60 | 439.40 | 0 | 16 | 37 |
| go | default | w2 | rate | 5 | 245 | 237-245 | 138.50 | 285.80 | 454.50 | 0 | 13 | 55 |
| go | default | w3 | max | 5 | 587 | 524-621 | 15.70 | 324.70 | 462.20 | 0 | 13 | 71 |
| go | default | w3 | rate | 5 | 242 | 237-244 | 120.90 | 291.70 | 551.80 | 0 | 13 | 71 |
| go | default | w4 | max | 5 | 35 | 30-39 | 1330.50 | 2994.60 | 3905.70 | 0 | 235 | 162 |
| go | default | w4 | rate | 5 | 20 | 20-20 | 207.10 | 423.60 | 549.70 | 0 | 57 | 73 |
| gofixed | default | w2 | max | 5 | 4069 | 3755-4224 | 9.50 | 29.80 | 53.90 | 0 | 10 | 97 |
| gofixed | default | w2 | rate | 5 | 250 | 250-250 | 18.20 | 44.10 | 92.20 | 0 | 10 | 17 |
| gopool | default | w1 | max | 5 | 4078 | 3305-4371 | 10.10 | 26.60 | 43.10 | 0 | 10 | 92 |
| gopool | default | w1 | rate | 5 | 400 | 400-400 | 3.00 | 14.00 | 82.00 | 0 | 9 | 18 |
| gopool | default | w2 | max | 5 | 641 | 553-687 | 58.00 | 207.20 | 325.20 | 0 | 9 | 27 |
| gopool | default | w2 | rate | 5 | 250 | 239-250 | 43.20 | 104.50 | 187.60 | 0 | 9 | 11 |
| gopool | default | w3 | max | 5 | 1823 | 1761-1937 | 19.70 | 71.90 | 133.30 | 0 | 9 | 93 |
| gopool | default | w3 | rate | 5 | 250 | 250-250 | 23.60 | 55.10 | 97.40 | 0 | 9 | 21 |
| gopool | default | w4 | max | 5 | 51 | 38-53 | 798.90 | 2415.50 | 3445.10 | 0 | 97 | 167 |
| gopool | default | w4 | rate | 5 | 20 | 20-20 | 183.10 | 328.20 | 484.40 | 0 | 64 | 67 |
| rust | ablation | w1 | max | 5 | 3233 | 3067-3374 | 13.60 | 28.00 | 45.60 | 0 | 8 | 95 |
| rust | ablation | w2 | max | 5 | 3467 | 3370-3735 | 12.90 | 24.40 | 36.70 | 0 | 8 | 87 |
| rust | ablation | w3 | max | 5 | 1941 | 1881-2010 | 21.40 | 46.60 | 76.10 | 0 | 7 | 87 |
| rust | auth | w1 | max | 5 | 3048 | 2662-3156 | 14.50 | 29.30 | 53.20 | 0 | 9 | 100 |
| rust | auth | w2 | max | 5 | 3267 | 2790-3311 | 13.60 | 26.80 | 40.40 | 0 | 9 | 93 |
| rust | bracket | w1 | max | 5 | 2818 | 2531-3178 | 15.20 | 34.20 | 57.30 | 0 | 9 | 98 |
| rust | bracket | w2 | max | 5 | 3110 | 2874-3343 | 14.10 | 29.60 | 45.30 | 0 | 9 | 92 |
| rust | bracket | w3 | max | 5 | 1688 | 1640-1881 | 24.20 | 53.90 | 88.30 | 0 | 7 | 88 |
| rust | cache | w1 | max | 5 | 9514 | 8506-10086 | 4.50 | 10.30 | 17.10 | 0 | 8 | 102 |
| rust | default | w1 | max | 5 | 3022 | 2738-3110 | 14.20 | 31.50 | 53.60 | 0 | 9 | 97 |
| rust | default | w1 | rate | 5 | 400 | 400-400 | 12.10 | 32.10 | 78.70 | 0 | 9 | 19 |
| rust | default | w2 | max | 5 | 2976 | 2800-3402 | 14.00 | 32.30 | 48.80 | 0 | 9 | 88 |
| rust | default | w2 | rate | 5 | 250 | 250-250 | 15.10 | 43.30 | 101.90 | 0 | 7 | 14 |
| rust | default | w3 | max | 5 | 1814 | 1545-2029 | 22.50 | 50.90 | 92.20 | 0 | 7 | 89 |
| rust | default | w3 | rate | 5 | 250 | 250-250 | 24.70 | 63.00 | 139.00 | 0 | 7 | 20 |
| rust | default | w4 | max | 5 | 73 | 70-80 | 643.80 | 944.20 | 1106.00 | 0 | 31 | 126 |
| rust | default | w4 | rate | 5 | 20 | 20-20 | 129.10 | 268.60 | 361.30 | 0 | 23 | 31 |
| rust | limiter | w1 | max | 5 | 3008 | 2551-3079 | 14.90 | 28.60 | 50.10 | 0 | 9 | 100 |
| rust | limiter | w2 | max | 5 | 3003 | 2366-3170 | 14.40 | 31.40 | 54.10 | 0 | 8 | 94 |
| rust | pool50 | w1 | max | 5 | 3400 | 2831-3477 | 12.20 | 31.20 | 54.00 | 0 | 11 | 96 |
| rust | pool50 | w2 | max | 5 | 3589 | 2923-3760 | 11.70 | 29.00 | 45.50 | 0 | 11 | 89 |
| rust | pool50 | w3 | max | 5 | 2254 | 1933-2506 | 17.10 | 52.10 | 97.20 | 0 | 11 | 84 |
| rust | traces | w1 | max | 5 | 2643 | 2454-2727 | 16.00 | 37.40 | 63.40 | 0 | 13 | 98 |
| rust | traces | w2 | max | 5 | 2772 | 2660-2975 | 15.40 | 33.10 | 54.90 | 0 | 12 | 95 |

## Where the CPU goes at maximum throughput

One run each, from `bench/cpu.sh` (100 is one core; the Docker VM has 4 CPUs and the containers have no CPU limit). `hey` is all its processes together, on the host.

| service | workload | service CPU % | database CPU % | hey CPU % |
|---|---|---|---|---|
| rust | w1 | 98 | 110 | 47 |
| rust | w2 | 85 | 99 | 43 |
| gopool | w1 | 92 | 101 | 69 |
| gopool | w2 | 24 | 303 | 13 |
