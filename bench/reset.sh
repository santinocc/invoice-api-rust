#!/bin/bash
# Gives the benchmark database back to the state of the seed. Run before every measurement.
set -euo pipefail
cd "$(dirname "$0")/.."
docker compose -f bench/compose.yml exec -T db psql -U invoice -d postgres -v ON_ERROR_STOP=1 \
  -c "DROP DATABASE IF EXISTS bench WITH (FORCE)" -c "CREATE DATABASE bench TEMPLATE seed" >/dev/null
