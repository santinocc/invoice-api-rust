#!/bin/bash
# Where is the CPU while a service runs at maximum throughput? One run per job, and for each the
# mean CPU of the service container, the database container and all the hey processes together
# (100 is one core). Samples are taken once a second while the load runs.
# Usage:  bench/cpu.sh "rust w1" "rust w2" "gopool w1"
set -uo pipefail
cd "$(dirname "$0")/.."
C="docker compose -f bench/compose.yml"
OUT=bench/results/raw

echo "| service | workload | service CPU % | database CPU % | hey CPU % |"
echo "|---|---|---|---|---|"
for job in "$@"; do
  set -- $job
  service=$1; workload=$2
  samples=$(mktemp)
  VARIANT=cpu bench/run.sh "$service" "$workload" max 1 >/dev/null 2>&1 &
  run=$!
  while kill -0 $run 2>/dev/null; do
    db=$(docker stats --no-stream --format '{{.CPUPerc}}' invoice-bench-db-1 2>/dev/null | tr -d '%')
    hey=$(ps -A -o %cpu=,comm= | awk '/hey$/ {s+=$1} END {print s+0}')
    echo "$db $hey" >>"$samples"
  done
  wait $run
  python3 - "$samples" "$OUT/$service-cpu-$workload-max-1.stats" "$service" "$workload" <<'PY'
import statistics, sys

samples, stats, service, workload = sys.argv[1:]
rows = [line.split() for line in open(samples) if len(line.split()) == 2]
loaded = [(float(d), float(h)) for d, h in rows if h and float(h) > 5]
cut = len(loaded) // 6  # leave out the start and the end of the load
steady = loaded[cut: len(loaded) - cut] or loaded
svc = [float(line.split()[0].rstrip("%")) for line in open(stats) if line.strip()]
print(f"| {service} | {workload} | {statistics.mean(svc):.0f} | "
      f"{statistics.mean(d for d, _ in steady):.0f} | {statistics.mean(h for _, h in steady):.0f} |")
PY
  rm -f "$samples"
done
