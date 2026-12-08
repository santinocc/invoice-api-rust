#!/bin/bash
# One-time preparation: builds both images and makes the database that every run starts from.
set -euo pipefail
cd "$(dirname "$0")/.."
C="docker compose -f bench/compose.yml"

python3 bench/payloads.py
$C --profile go --profile rust build
$C up -d --wait db

# The database "seed" holds the schema and the data. Each run gets a copy of it (see reset.sh).
$C exec -T db psql -U invoice -d postgres -v ON_ERROR_STOP=1 \
  -c "DROP DATABASE IF EXISTS seed WITH (FORCE)" -c "CREATE DATABASE seed"

# The Rust service applies its migrations when it starts, so let it do that on the empty seed
# database. The Go service needs the same tables and finds them there.
BENCH_DB=seed $C --profile rust up -d rust
for i in $(seq 1 60); do
  curl -sf http://127.0.0.1:18081/healthz >/dev/null && break
  sleep 1
done
curl -sf http://127.0.0.1:18081/healthz >/dev/null || { echo "the Rust service did not start"; exit 1; }
$C --profile rust stop rust
$C --profile rust rm -f rust

$C exec -T db psql -U invoice -d seed -v ON_ERROR_STOP=1 <bench/seed.sql
$C exec -T db psql -U invoice -d seed -tA -c "SELECT count(*) || ' invoices, ' || (SELECT count(*) FROM invoice_items) || ' items' FROM invoices"
