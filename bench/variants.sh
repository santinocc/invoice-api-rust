#!/bin/bash
# The Rust-only variants: each switches one thing on (or changes it) and is measured at maximum
# throughput, in rounds, in a different order every round, next to the default configuration.
# Usage:  bench/variants.sh          (ROUNDS=5 by default)
set -uo pipefail
cd "$(dirname "$0")/.."
C="docker compose -f bench/compose.yml"
ROUNDS=${ROUNDS:-5}
SECRET=bench-only-secret-not-used-anywhere-else-0123456789
# variant:workload pairs, in the order of the first round
JOBS=${JOBS:-"default:w1 default:w2 default:w3 pool50:w1 pool50:w2 pool50:w3 cache:w1 limiter:w1 limiter:w2 auth:w1 auth:w2 traces:w1 traces:w2"}

reverse() {
  local out="" item
  for item in "$@"; do out="$item $out"; done
  echo "$out"
}

$C --profile variants up -d redis jaeger >/dev/null
trap '$C --profile variants stop redis jaeger >/dev/null 2>&1' EXIT

for round in $(seq 1 "$ROUNDS"); do
  if [ $((round % 2)) -eq 1 ]; then ORDER=$JOBS; else ORDER=$(reverse $JOBS); fi
  for job in $ORDER; do
    variant=${job%%:*}; workload=${job##*:}
    # Only what the variant needs is set; everything else stays at the default.
    unset CACHE_ENABLED RATE_LIMIT_PER_MINUTE JWT_SECRET REDIS_URL OTLP_ENDPOINT TRACE_SAMPLE_RATIO DB_MAX_CONNECTIONS BENCH_TOKEN
    case $variant in
      default) ;;
      pool50) export DB_MAX_CONNECTIONS=50 ;;
      cache) export CACHE_ENABLED=true REDIS_URL=redis://redis:6379 ;;
      limiter) export RATE_LIMIT_PER_MINUTE=100000000 REDIS_URL=redis://redis:6379 ;;
      auth) export JWT_SECRET=$SECRET; BENCH_TOKEN=$(JWT_SECRET=$SECRET python3 bench/token.py); export BENCH_TOKEN ;;
      traces) export OTLP_ENDPOINT=http://jaeger:4317 TRACE_SAMPLE_RATIO=1.0; $C --profile variants restart jaeger >/dev/null ;;
    esac
    $C --profile variants exec -T redis redis-cli FLUSHALL >/dev/null 2>&1
    echo "$(date +%H:%M:%S) round $round $variant $workload"
    if ! VARIANT=$variant bench/run.sh rust "$workload" max "$round" >/dev/null 2>&1; then
      echo "$(date +%H:%M:%S) FAILED round $round $variant $workload"
    fi
  done
  echo "$(date +%H:%M:%S) ROUND $round FINISHED"
done
echo "BATCH FINISHED"
