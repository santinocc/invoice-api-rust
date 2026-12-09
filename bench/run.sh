#!/bin/bash
# One measurement.  Usage:  bench/run.sh <go|gopool|gofixed|rust> <w1|w2|w3|w4> <max|rate> <run number> [requests per second]
#   max   as many requests as 50 connections can make
#   rate  a fixed number of requests per second in total (the last argument), for latency at equal load
# Set CONNS=10 to use fewer connections for w2-w4 (useful at a low fixed rate).
# Set BENCH_TOKEN=<jwt> to send a bearer token (see token.py).
# Set VARIANT=name to label a Rust variant (for example VARIANT=cache with CACHE_ENABLED=true set).
set -euo pipefail
cd "$(dirname "$0")/.."

SERVICE=$1; WORKLOAD=$2; MODE=$3; N=$4; RATE=${5:-0}
VARIANT=${VARIANT:-default}
WARMUP=${WARMUP:-10}
DURATION=${DURATION:-30}
C="docker compose -f bench/compose.yml"
case $SERVICE in
  go) PORT=18080 ;;
  gopool) PORT=18082 ;;
  gofixed) PORT=18083 ;;
  rust) PORT=18081 ;;
  *) echo "service must be go, gopool, gofixed or rust"; exit 2 ;;
esac
BASE=http://127.0.0.1:$PORT
OUT=bench/results/raw
mkdir -p "$OUT"
NAME=$SERVICE-$VARIANT-$WORKLOAD-$MODE-$N
rm -f "$OUT/$NAME".*

CONNS=${CONNS:-50}   # connections for w2-w4 (w1 always uses 50, shared between 20 invoices)
AUTH=()  # a bearer token from BENCH_TOKEN, for the variant with auth on
if [ -n "${BENCH_TOKEN:-}" ]; then AUTH=(-H "Authorization: Bearer $BENCH_TOKEN"); fi
QPS=()   # the per-connection rate limit hey takes; empty means no limit
if [ "$MODE" = rate ]; then
  if [ "$WORKLOAD" = w1 ]; then QPS=(-q $((RATE / 50))); else QPS=(-q $((RATE / CONNS))); fi
fi

# Starts the load for $1 seconds and writes what hey sees to files starting with $2.
load() {
  local seconds=$1 prefix=$2 i=0 id conns pids=()
  case $WORKLOAD in
    w1) # 20 invoices, 50 connections shared between them
      while read -r id; do
        conns=2; [ $i -lt 10 ] && conns=3
        hey -z "${seconds}s" ${AUTH[@]+"${AUTH[@]}"} -c $conns ${QPS[@]+"${QPS[@]}"} -o csv "$BASE/invoices/$id" >"${prefix}.part$i.csv" 2>/dev/null &
        pids+=($!)
        i=$((i + 1))
      done <bench/payloads/ids.txt
      wait "${pids[@]}" ;;
    w2)
      hey -z "${seconds}s" ${AUTH[@]+"${AUTH[@]}"} -c "$CONNS" ${QPS[@]+"${QPS[@]}"} -o csv "$BASE/invoices?limit=20" >"${prefix}.part0.csv" 2>/dev/null ;;
    w3)
      hey -z "${seconds}s" ${AUTH[@]+"${AUTH[@]}"} -c "$CONNS" ${QPS[@]+"${QPS[@]}"} -m POST -T application/json -D bench/payloads/create.json -o csv "$BASE/invoices" >"${prefix}.part0.csv" 2>/dev/null ;;
    w4)
      hey -z "${seconds}s" ${AUTH[@]+"${AUTH[@]}"} -c "$CONNS" ${QPS[@]+"${QPS[@]}"} -m POST -T application/json -D bench/payloads/reconcile.json -o csv "$BASE/reconcile" >"${prefix}.part0.csv" 2>/dev/null ;;
    *) echo "workload must be w1, w2, w3 or w4"; exit 2 ;;
  esac
}

bench/reset.sh
$C --profile "$SERVICE" up -d --force-recreate "$SERVICE" >/dev/null
for i in $(seq 1 60); do
  curl -sf "$BASE/healthz" >/dev/null && break
  sleep 1
done
curl -sf "$BASE/healthz" >/dev/null || { echo "the service did not start"; exit 1; }

load "$WARMUP" "$OUT/$NAME.warmup"
rm -f "$OUT/$NAME.warmup".*
# Memory and CPU of the container, once a second, while the load runs.
( while true; do docker stats --no-stream --format '{{.CPUPerc}} {{.MemUsage}}' "invoice-bench-$SERVICE-1" >>"$OUT/$NAME.stats" 2>/dev/null; sleep 1; done ) &
STATS=$!
load "$DURATION" "$OUT/$NAME"
kill $STATS 2>/dev/null || true
wait $STATS 2>/dev/null || true

$C --profile "$SERVICE" stop "$SERVICE" >/dev/null
echo "$NAME done"
