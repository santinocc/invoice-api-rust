# Benchmark: the Go service against the Rust one

Everything needed to measure the two services under the same conditions. The results and what they
mean are in the main README, not here. The Go service is built from its own repository
(`../invoice-api`, next to this one) and is not changed.

## What is the same for both

- Each runs in a container with 2 CPUs and 512 MB; PostgreSQL has 2 CPUs and 1 GB.
- The same database: 10,000 invoices with 3 items each (`seed.sql`), copied fresh before every run.
- The same load tool (`hey`, on the host), with 50 connections.
- Release builds. Only one service runs at a time.

## Steps

```sh
bench/setup.sh        # once: builds both images, makes the seeded database (a few minutes)
python3 bench/check.py   # the two services must give the same answers before anything is timed

# One measurement: service, workload, mode, run number
bench/run.sh go   w1 max 1
bench/run.sh rust w1 max 1
bench/run.sh rust w2 rate 1 2000      # a fixed 2,000 requests per second

python3 bench/summarize.py            # the table of everything in bench/results/raw
```

Workloads: `w1` read one invoice (20 different ones), `w2` list 20 invoices, `w3` create an
invoice, `w4` reconcile 110 payments. A run is a 10-second warm-up and then 30 seconds of load
(`WARMUP` and `DURATION` change that). For a Rust variant set the variable the feature needs and a
label, for example `CACHE_ENABLED=true REDIS_URL=redis://redis:6379 VARIANT=cache bench/run.sh rust w1 max 1`
(the `redis` container comes from `docker compose -f bench/compose.yml --profile variants up -d redis`).

Raw files go to `bench/results/raw/` and are not committed.

## Before you trust a number

Close the browser and other heavy programs, keep the laptop plugged in, and repeat each
measurement several times: a laptop is not a quiet machine.
