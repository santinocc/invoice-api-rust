#!/bin/bash
# A whole batch of measurements, one round after the other.
# Usage:  bench/batch.sh max                      maximum throughput, 5 rounds
#         bench/batch.sh rate w1=3000 w2=800 ...  a fixed rate per workload (requests per second in total)
# Every round runs every workload for every service. The order of the services flips from one
# round to the next, so slow drift (a warm laptop, background tasks) does not favour one of them.
# Set SERVICES="go gopool rust" and ROUNDS=5 to change what is measured.
set -uo pipefail
cd "$(dirname "$0")/.."

MODE=${1:-max}
shift || true
SERVICES=${SERVICES:-"go gopool rust"}
ROUNDS=${ROUNDS:-5}
WORKLOADS=${WORKLOADS:-"w1 w2 w3 w4"}

reverse() {
  local out="" item
  for item in "$@"; do out="$item $out"; done
  echo "$out"
}

for round in $(seq 1 "$ROUNDS"); do
  if [ $((round % 2)) -eq 1 ]; then ORDER=$SERVICES; else ORDER=$(reverse $SERVICES); fi
  for workload in $WORKLOADS; do
    for service in $ORDER; do
      RATE=0
      if [ "$MODE" = rate ]; then
        for arg in "$@"; do
          case $arg in "$workload="*) RATE=${arg#*=} ;; esac
        done
        if [ "$RATE" = 0 ]; then echo "no rate given for $workload"; continue; fi
      fi
      CONNS=50; [ "$MODE" = rate ] && [ "$workload" = w4 ] && CONNS=10   # w4 runs at a very low rate
      export CONNS
      echo "$(date +%H:%M:%S) round $round $service $workload $MODE $RATE"
      if ! bench/run.sh "$service" "$workload" "$MODE" "$round" "$RATE" >/dev/null 2>&1; then
        echo "$(date +%H:%M:%S) FAILED round $round $service $workload"
      fi
    done
  done
  echo "$(date +%H:%M:%S) ROUND $round FINISHED"
done
echo "BATCH FINISHED"
