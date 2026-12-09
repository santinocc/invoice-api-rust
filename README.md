# invoice-api-rust

An invoice API written in Rust, built as a learning project. It is a port of my [Go invoice API](https://github.com/santinocc/invoice-api): the same database tables, the same HTTP endpoints and the same rules, so the two services can be compared fairly at the end, with a short written benchmark.

This is a learning project, built with guidance from Claude Code. The assistant sets up the boilerplate (the project, CI, Docker), explains each concept and reviews my work. I write the core pieces myself.

## Status

All 8 stages are finished. This list shows only what is actually done.

- [x] A Cargo project with the compiler pinned (Rust 1.99.0), and CI that runs `cargo fmt --check`, `cargo clippy` and `cargo test`
- [x] A local environment in Docker Compose: PostgreSQL, Redis and Jaeger (a trace viewer)
- [x] The database schema, copied from the Go project as the first SQLx migration
- [x] Stage 1, the domain rules in plain Rust with 41 unit tests, no web framework yet:
  - tax per rate, rounded down once per rate, as in the Go service
  - invoice validation, with the same error messages and the same order of checks
  - strict `YYYY-MM-DD` dates, using the `time` crate
  - reconcile: matching bank transactions to invoices by amount, then by vendor, with two passes so a double claim is ambiguous
  - validation of the reconcile request (1 to 1000 transactions, unique ids, positive amounts, valid dates)
- [x] Stage 2, the HTTP API (Axum) on PostgreSQL (SQLx), with the same endpoints and the same error messages as the Go service (see the table below)
- [x] Stage 3, Tokio (these parts have no Go counterpart):
  - graceful shutdown: on Ctrl-C or SIGTERM the server stops taking connections and finishes the requests in flight
  - a background worker that refreshes the overdue figures (how many invoices are past their due date, and their total) every 30 seconds
  - `POST /invoices` tells the worker "invoice created" through a bounded channel. The handler never waits: if the channel is full the event is dropped and counted
  - a clean stop order: the server first, then the worker counts what is still queued, with a 5-second limit before the program gives up on it
  - `GET /stats` shows what the worker knows
- [x] Stage 4, one gRPC endpoint (Tonic): `InvoiceService.GetInvoice`, the same lookup as `GET /invoices/{id}`, on its own port. The `.proto` file is compiled at build time by `protox`, a Protobuf compiler written in Rust, so `protoc` does not have to be installed. Both servers share one stop signal, and the worker still stops last.
- [x] Stage 5, security and Redis (all of it is Rust-only and switched off by default, see [Security and Redis](#security-and-redis)):
  - JWT (HS256) with three roles, `reader` < `writer` < `admin`, checked on every HTTP route except `/healthz` and on the gRPC call. A small program, `mint_token`, signs tokens for testing
  - a Redis cache for `GET /invoices/{id}`: cache-aside, 60-second expiry
  - a Redis rate limiter: fixed window per caller, `429` with `Retry-After`
  - Redis trouble never fails a request: both the cache and the limiter fail open, and count their errors
- [x] Stage 6, observability (always on unless noted, see [Observability](#observability)):
  - logs with `tracing`: `LOG_FORMAT=json` for one JSON object per line, `RUST_LOG` for how much
  - every request gets an `x-request-id` and runs inside a span with its method, route and id
  - Prometheus metrics on their own port: requests by route and status, how long they take, requests in flight, cache, rate limiter, gRPC calls, the worker's figures and the database pool
  - traces with OpenTelemetry to Jaeger, only when `OTLP_ENDPOINT` is set
  - Prometheus is in the Docker Compose file, ready to read the metrics
- [x] Stage 7, the Go-vs-Rust benchmark, with its scripts and results (see [Benchmark](#benchmark))
- [x] Stage 8, the write-up: an architecture diagram, a Dockerfile (see [As a container](#as-a-container)) and a note on what I learned coming from Java and Go
- [x] 214 tests: 126 unit tests, 16 API tests (the whole app, with a real database), 9 auth tests, 7 cache tests, 9 rate limiter tests (these need Redis), 7 tests of the other metrics, 8 tests of the request metrics and ids, 5 trace tests (the spans are read from memory, Jaeger is not needed), 10 gRPC tests (the service directly, over a real port with the generated client, and with tokens), 2 shutdown tests, 10 store tests and 5 worker tests. Each database test creates its own throwaway database. CI runs them against PostgreSQL and Redis services.

Not done yet:

- [ ] The benchmark again with real CPU limits (2 CPUs per container), since the limits in the Compose file were not applied

Left out on purpose: Kubernetes (I did it in another project), updating or deleting invoices (the Go service does not have them either), a login endpoint (tokens come from `mint_token`), a token bucket limiter (a fixed window is simpler), cache invalidation (invoices never change) and protection against a cache stampede (many requests for one cold key reach the database together), a rate limit on gRPC, and reading `X-Forwarded-For` behind a proxy, a Grafana dashboard (Prometheus has its own page for looking at the numbers), and reading a trace id that a caller sends (nothing calls this service yet).

## How it fits together

```mermaid
flowchart LR
    subgraph service [invoice-api-rust, one process]
        http[Axum HTTP: JWT, rate limit, request id]
        grpc[Tonic gRPC: JWT]
        store[SQLx store]
        worker[Tokio worker: overdue figures]
        metrics[Metrics page, port 9100]
        http --> store
        grpc --> store
        http -->|"invoice created (bounded channel)"| worker
        worker --> store
    end

    http_client([HTTP client]) -->|"REST, port 8080"| http
    grpc_client([gRPC client]) -->|"port 50051"| grpc
    store --> pg[(PostgreSQL)]
    http -.->|"cache, rate limit counters"| redis[(Redis)]
    prometheus[Prometheus] -->|"scrapes"| metrics
    service -.->|"traces, when OTLP_ENDPOINT is set"| jaeger[Jaeger]
```

Solid arrows are always there. Dotted ones are optional: Redis (cache and limiter) and Jaeger are switched on with environment variables, and the service works without them.

## Endpoints

| Method and path | What it does |
|---|---|
| `GET /healthz` | `{"status":"ok"}` |
| `POST /invoices` | Creates an invoice from JSON, calculates its totals, answers `201` |
| `GET /invoices/{id}` | One invoice with its items. An unknown or malformed id is `404` |
| `GET /invoices?vendor=&due_before=&limit=&cursor=` | A page of invoice summaries (no items), ordered by due date then id. `limit` is 1 to 100 (default 20). When there is a next page the answer holds `next_cursor`, which you pass back as `cursor` |
| `POST /reconcile` | Suggests which invoice each bank transaction pays: `matched`, `ambiguous` and `unmatched`. It saves nothing, so repeating a request is harmless |
| `GET /stats` | Only in this Rust version. The overdue count and total from the worker's last refresh, the invoices created since the server started, and `events_dropped` (events that never reached the worker) |

Errors are always `{"error": "..."}`. The lists use keyset pagination (a bookmark of the last row seen instead of an offset), so a page costs the same however deep it is.

### Where this service differs from the Go one

- **The list query is built at runtime.** Every other query is checked against the real schema when the code compiles (SQLx `query!`). The list has optional filters, so its SQL text changes with the request and cannot be checked that way. A test covers every combination of filters instead.
- **A bad `tax_rate` is reported first.** If an invoice has a bad tax rate and another problem, the tax rate message wins. Go reports problems in the order of its checks.
- **A repeated query parameter** such as `?limit=1&limit=2` is a `400` with a plain-text body from Axum. Go takes the first value.
- **The worker, the events and `GET /stats` are new.** The Go service has none of them. On the request path they add one non-blocking `try_send` to `POST /invoices`. The worker's own query runs once every 30 seconds, and `STATS_INTERVAL_SECS` changes that.
- **Unix only.** `main.rs` listens for SIGTERM, which exists only on Unix (Linux and macOS), so the program does not build on Windows. The library and the tests do not depend on it.

### gRPC

| Call | What it does |
|---|---|
| `invoice.v1.InvoiceService/GetInvoice` | One invoice with its items by id, with the same fields as the REST answer. A missing or malformed id is `NOT_FOUND` (like the REST `404`), any other failure is `INTERNAL` |

The contract is in [`proto/invoice.proto`](proto/invoice.proto). The server listens on `GRPC_PORT` (default 50051), without TLS. The Go service has no gRPC, so the Go-vs-Rust benchmark compares HTTP with HTTP only. To try it by hand you need a gRPC client such as `grpcurl`; the tests use the generated Rust client.

## Security and Redis

Nothing here is on unless you set its variable, so the plain service behaves as before and the Go-vs-Rust comparison stays like for like.

| Variable | Effect |
|---|---|
| `JWT_SECRET` | At least 32 bytes. Turns auth on. Unset: every route is open and the program says so at start-up |
| `CACHE_ENABLED` | `true` caches `GET /invoices/{id}` in Redis for 60 seconds. Unset or `false` is off. Needs `REDIS_URL` |
| `RATE_LIMIT_PER_MINUTE` | A whole number of 1 or more: each caller may make that many requests per minute. Unset is off (do not leave it empty). Needs `REDIS_URL` |
| `REDIS_URL` | For example `redis://127.0.0.1:6380` |

**Roles.** A token holds one `role`. `reader` may use the `GET /invoices` routes and `GetInvoice`, `writer` may also use `POST /invoices` and `POST /reconcile`, `admin` may also use `GET /stats`. A missing, bad or expired token is `401` (with `WWW-Authenticate: Bearer`), a role that is too low is `403`. The token is checked before the body is read. Tokens are signed with HS256 and the algorithm is fixed, so a token that says `alg: none` is refused. On gRPC the token goes in the `authorization` metadata, and a bad one is `UNAUTHENTICATED`. Every role may call `GetInvoice`, so `PERMISSION_DENIED` cannot happen there yet.

To make a token (subject, role, seconds it stays valid):

```sh
JWT_SECRET=$(printf 'x%.0s' {1..32}) cargo run --bin mint_token -- ana writer 3600
curl -H "Authorization: Bearer <the token>" localhost:8080/invoices
```

**Cache.** The handler asks Redis first, then PostgreSQL, then stores the answer. Only found invoices are stored, a `404` never is. There is no invalidation: invoices cannot change, so the 60-second expiry only limits memory.

**Rate limit.** Each caller has a counter in Redis. The first request starts a one-minute window and the counter disappears when it ends. A caller is the subject of a valid token, otherwise the address of the connection. `/healthz` is never limited. The answer over the limit is `429` with `Retry-After` in seconds. Behind a proxy every caller would share the proxy's address, which is why `X-Forwarded-For` is a next step and not done.

**When Redis is down.** Each Redis call has a 50 ms limit. On an error or a timeout the cache acts as a miss and the limiter lets the request in. The error is counted, and the first one and every thousandth are logged. The counters are not shown anywhere yet: Stage 6 turns them into metrics.

## Observability

| Variable | Effect |
|---|---|
| `LOG_FORMAT` | `pretty` (default) is one readable line per event, `json` is one JSON object per line. Anything else stops the start-up |
| `RUST_LOG` | How much is logged, for example `debug`, or `invoice_api_rust=debug,sqlx=warn`. Default `info`. A value that cannot be read stops the start-up |
| `METRICS_PORT` | The port of `GET /metrics` (default 9100). It is a separate port, so the API's token check and rate limit never see it |
| `OTLP_ENDPOINT` | The address of an OpenTelemetry collector, for example `http://127.0.0.1:4317` (Jaeger). Unset means no traces are sent. Do not leave it empty |
| `TRACE_SAMPLE_RATIO` | A number from 0 to 1: the share of traces that start here and are kept. Default 1 |

**Logs.** Events carry fields (`address=0.0.0.0:8080`), not only text. Every line written while a request runs also carries the request's id and route. The line "request finished" with the status and the time taken is at `debug` level, because a busy service should not write a line for every request by default: the metrics count them.

**Request ids.** Each answer has an `x-request-id` header. If the caller sends one, it is kept, so a request can be followed across services.

**Metrics.** `curl localhost:9100/metrics` shows, in the Prometheus text format:

| Metric | What it counts |
|---|---|
| `http_requests_total{method,route,status}` | Requests. `route` is the pattern (`/invoices/{id}`), never the real path, and a path no route matches is `unmatched`; a method other than the usual seven is `OTHER`. So the number of series stays small whatever a client sends |
| `http_request_duration_seconds{method,route}` | A histogram of the time taken, in buckets from 1 ms to 5 s |
| `http_requests_in_flight` | Requests being served now. A request whose caller hangs up still counts down |
| `cache_requests_total{result}` | `hit`, `miss` or `error` |
| `rate_limit_requests_total{result}` | `allowed`, `limited` or `error` |
| `grpc_requests_total{code}` | gRPC calls by status code, including the calls the token check turns away |
| `events_dropped_total` | Events that did not fit in the worker's channel |
| `invoices_overdue`, `invoices_overdue_amount` | The worker's figures after its last refresh |
| `db_pool_connections{state}` | Database connections `idle` and `used`, read at the moment of the scrape |

The cache and rate limiter errors, and the dropped events, were counted before in memory (the tests read those); the metrics are the same numbers shown outside.

Prometheus is in the Compose file and reads the service every 5 seconds (settings in `prometheus.yml`). With the service running on your machine:

```sh
docker compose up -d prometheus
```

then open <http://localhost:9090>, choose Status, then Targets: `invoice-api-rust` should be `UP`. A query to try: `rate(http_requests_total[1m])`.

**Traces.** Start the service with `OTLP_ENDPOINT=http://127.0.0.1:4317`, make some requests, open Jaeger at <http://localhost:16686>, choose the service `invoice-api-rust` and click Find Traces. A request is one trace: the `request` span holds the steps inside it as children (`rate_limit.check`, `cache.get`, `store.get_invoice`, `cache.put`). gRPC calls are traces too, and so is each refresh of the stats worker. Traces are sent in batches, and the last ones are sent when the program stops. Without `OTLP_ENDPOINT` nothing is sent, but the spans are still created, which costs a little; Stage 7 measures it.

## Benchmark

The Go service and this one, measured under the same conditions: same database and data, same load tool, both in containers with the same memory limit and no CPU limit. Every number comes from the scripts in [`bench/`](bench/) and the full table is in [`bench/results/summary.md`](bench/results/summary.md). This is a small experiment on a laptop, not a verdict on two languages: read "What this does not show" before quoting any number.

**Setup.** Apple M1 (8 cores, 8 GB), macOS 15.6, Docker with a 4 CPU / 4 GB virtual machine. Each service in its own container with a 512 MB memory limit, PostgreSQL 17.10 with 1 GB, and no CPU limit: the containers share the virtual machine's 4 CPUs (the CPU limits in my Compose file were ignored by the Compose version I used, which I only found at the end, see "What this does not show"). Release builds (Go 1.27.4, Rust 1.99.0), linux/arm64. The load comes from [`hey`](https://github.com/rakyll/hey) 0.1.5 on the host. The database holds 10,000 invoices with 3 items each and is copied fresh from a seed before every run. Before any timing, `bench/check.py` sends the same 72 requests to every service and requires the same answers (it found one real difference, an error message, which is fixed).

**Method.** A run is a 10-second warm-up and then 30 seconds of load. Each cell is the median of 5 runs, taken in rounds with the order of the services flipped every round, so a warming laptop does not favour one of them. Percentiles are exact, computed from every request. There are two ways of loading: *maximum throughput* (50 connections, as many requests as they can make) and *a fixed rate* (about half of what the slowest service can do, to compare latency at equal load).

Four workloads: **w1** `GET /invoices/{id}` (20 different invoices), **w2** `GET /invoices?limit=20`, **w3** `POST /invoices`, **w4** `POST /reconcile` with 110 transactions.

Besides the Go service as it is (`go`), there are two Go builds made only for this benchmark (the Go repository is not changed): `go, pool 10` limits the database pool to 10 connections, like this service, and `go, pool 10 + ORDER BY` also qualifies the column in the list query's `ORDER BY` (see "Two findings").

### Maximum throughput

Requests per second, median of 5 (p95 latency in ms in brackets). Higher is better for the first number, lower for the second.

| | go | go, pool 10 | go, pool 10 + ORDER BY | rust |
|---|---|---|---|---|
| w1 read one | 827 (306) | 4078 (27) | not measured | 3022 (32) |
| w2 list 20 | 499 (292) | 641 (207) | 4069 (30) | 2976 (32) |
| w3 create | 587 (325) | 1823 (72) | not measured | 1814 (51) |
| w4 reconcile | 35 (2995) | 51 (2416) | not measured | 73 (944) |

Peak memory is under 16 MiB for every service on w1 to w3. On w4 it is 235 MiB for `go`, 97 MiB for `go, pool 10` and 31 MiB for `rust`.

### Latency at a fixed rate

The same load for everyone: w1 400, w2 250 and w3 250 requests per second, w4 20 per second on 10 connections. p50 / p95 in ms, lower is better. The plain Go service could not keep up with the rate on w1 to w3 (it made 377, 245 and 242 per second), so its latencies come from a saturated service.

| | go | go, pool 10 | go, pool 10 + ORDER BY | rust |
|---|---|---|---|---|
| w1 at 400/s | 31.6 / 216 | 3.0 / 14 | not measured | 12.1 / 32 |
| w2 at 250/s | 138 / 286 | 43 / 105 | 18 / 44 | 15 / 43 |
| w3 at 250/s | 121 / 292 | 24 / 55 | not measured | 25 / 63 |
| w4 at 20/s | 207 / 424 | 183 / 328 | not measured | 129 / 269 |

### Two findings about the Go service

Both were found by the benchmark, not planned.

1. **The connection pool.** Go's `database/sql` has no limit on open connections and keeps only 2 idle ones, so under 50 clients it opened and closed connections all the time: 46 connections at once, against 10 for the Rust service. Limiting the pool to 10 made `go` between 3 and 5 times faster on w1 and w3.
2. **The list query.** `SELECT ..., due_date::text AS due_date ... ORDER BY due_date, id` sorts by the text output column, not by the table column, so PostgreSQL cannot use the index and reads the whole table for every list (`EXPLAIN`: 124 pages and 3.3 ms, against 23 pages and 0.4 ms when the column is qualified as `invoices.due_date`). The results are identical; the cost is not, and it grows with the table. The Rust query qualifies the column. The same unqualified `ORDER BY` is in Go's reconcile query. The Go repository has not been changed.

### What Rust does on top, and what it costs

This service does more work per request than the Go one: a request id, a tracing span, request metrics, and optionally JWT checks, a Redis cache, a Redis rate limiter and traces. These are Rust variants, each measured at maximum throughput next to the default (requests per second, median of 5):

| | w1 | w2 | w3 |
|---|---|---|---|
| default (all of these off) | 3022 | 2976 | 1814 |
| database pool of 50 | 3400 | 3589 | 2254 |
| Redis cache on | 9514 | not measured | not measured |
| rate limiter (very high limit) | 3008 | 3003 | not measured |
| JWT checks on | 3048 | 3267 | not measured |
| traces to Jaeger, every request | 2643 | 2772 | not measured |
| ablation: no request-id, trace or metrics layers | 3233 | 3467 | 1941 |

The cache row is the cost of a hit against a database read, not a hit rate. The ablation is a throwaway build, not in this repository. Measuring the default again right after it gave 2818, 3110 and 1688, so differences under about 7% are noise.

### What I take from these numbers

With the Go service as I wrote it, Rust was faster on all four workloads, between 2 and 6 times. Most of that came from two problems in the Go service, not from Go itself: a database pool with no limit, and an `ORDER BY` that could not use the index. With both fixed, Go was about 35% faster than Rust on the two read endpoints (`GET /invoices/{id}` and the list), tied on creating invoices, and slower on the reconcile endpoint, which is CPU-heavy: there Rust did 1.4 times the throughput and used about a third of the memory. So which language fits depends on the traffic: a read-heavy service favours Go in this test, a reconcile-heavy or memory-limited one favours Rust. Part of Rust's deficit on reads is work this service does on every request (about 7 to 17% in the ablation) and part is a small pool (12 to 24%), but I did not find the rest. At maximum throughput the service used about one core and the database a little more than one, out of the four the Docker VM has, so the limit was something else, probably time spent waiting on database round trips, and I did not measure which. These are 30-second runs on a laptop, so I trust differences of 10% or more and nothing smaller. Next I would run the load generator on a separate machine and look at the database round trips with tracing.

### What this does not show

- A laptop is not a server: the load generator, both services and PostgreSQL share one machine, and Docker on a Mac runs in a virtual machine.
- Runs last 30 seconds on a database with 10,000 invoices that fits in memory. Nothing here says how either service behaves for hours or with a large table.
- `hey` runs one process per invoice for w1, and its latency figures include its own scheduling.
- Both services were tested as they are, not tuned. The Go service with a pool limit is a change made only for this benchmark.
- With equal pool and equal query plan, the Go service was still about 30 to 35% faster than this one on w1 and w2 at maximum throughput. Removing the request-id, trace and metrics layers recovered 7 to 15% and a larger pool 12 to 24%, so those are part of it. I did not find the rest and I do not claim a cause.
- The containers had no CPU limit: `cpus: 2` in the Compose file was ignored (the Compose version I used needs `deploy.resources.limits.cpus`), and I saw it only at the end because the database used 3 cores in one run. Memory limits did apply. All services ran under the same conditions, but not the "2 CPUs each" I designed, and the numbers could change with real limits.
- At maximum throughput the service used about one core and the database a little more than one (see `bench/cpu.sh` and the table in `bench/results/summary.md`), out of the VM's four. The exception is the list endpoint of the plain Go service, where the database used about 3 cores and the service 24%: that run was limited by the database. For the rest I think the limit was waiting, but I did not measure it.
- Synthetic data, one data size, one machine: no confidence intervals beyond the minimum and maximum of 5 runs in the summary file.

To repeat it, see [`bench/README.md`](bench/README.md).

## What I learned coming from Java and Go

- **Layout.** The tests in `tests/` are separate programs, so they can only use code from a library crate: `src/lib.rs` holds the modules and `src/main.rs` just starts the program. Builds felt slower than in Go; I did not measure it.
- **Errors.** There is more to write than in Go: every kind of failure is its own case in an enum, and the compiler makes every `match` cover all of them. In exchange the signature of a function says what can fail, and I cannot forget to turn an error into an HTTP status.
- **Async.** A Rust future does nothing until it is awaited, and the runtime (Tokio) is a choice, where goroutines come with Go. When a client disconnects, the request's future is dropped half way, so the in-flight gauge needed a `Drop` guard (and a test) to count down.
- **SQL checked at build time.** `sqlx::query!` checks each query against the database when the program is built, and the saved `.sqlx` data lets CI do the same without one. The price is regenerating that data when a query changes.
- **The learning curve.** Rust took me longer than Go: ownership, lifetimes and traits (the `Auth<L>` extractor) are more to learn before the code feels natural.

## Requirements

- Docker with Docker Compose
- Rust 1.99.0. The version is pinned in `rust-toolchain.toml`, so `rustup` installs it when you first run `cargo`.

## Run

```sh
docker compose up -d --wait
cp .env.example .env
set -a; source .env; set +a   # the program reads DATABASE_URL and PORT from the environment, not from the file
cargo run
```

The program applies the database migrations when it starts. `PORT` defaults to 8080: if something else already uses it, set another one (for example `PORT=3000`). `STATS_INTERVAL_SECS` (default 30) sets how often the worker refreshes. It must be a whole number of 1 or more, otherwise the program refuses to start.

`GRPC_PORT` (default 50051) is the gRPC port. For auth, the cache and the limiter see [Security and Redis](#security-and-redis).

To stop it, press Ctrl-C or send SIGTERM: both servers finish the requests in flight, then the worker stops, then the program exits.

A quick try:

```sh
curl -s -X POST localhost:8080/invoices -d '{"vendor":"Example Supplies","issue_date":"2026-11-01","due_date":"2026-11-30","items":[{"description":"Rice","quantity":2,"unit_price":540,"tax_rate":8}]}'
curl -s 'localhost:8080/invoices?limit=5'
```

The services use these local ports: PostgreSQL 5434, Redis 6380, Prometheus 9090 (<http://localhost:9090>), Jaeger UI 16686 (<http://localhost:16686>), and 4317 and 4318 for traces. The service itself uses 8080 (HTTP), 50051 (gRPC) and 9100 (metrics). The PostgreSQL port differs from the Go project's (5432) so both can run together. The settings are in `.env.example`.

### As a container

```sh
docker build -t invoice-api-rust .
docker run --rm -p 8080:8080 -p 50051:50051 -p 9100:9100 \
  -e DATABASE_URL=postgres://invoice:invoice@host.docker.internal:5434/invoice \
  invoice-api-rust
```

The image is about 115 MB: the program built in a Rust image, then copied into a small Debian one and run as a user that is not root. `DATABASE_URL` is the only setting it needs (the example reaches the Compose database through `host.docker.internal`, which Docker Desktop provides); the optional ones are in `.env.example`. The image has not been published anywhere.

## Test

The database tests need the PostgreSQL container from `docker compose up` and `DATABASE_URL` set as above. The cache and rate limiter tests also need Redis from the same compose file (`REDIS_URL`, default `redis://127.0.0.1:6380`).

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

## Changing a query

The SQL checks run at compile time against a live database. To build without one (CI does), SQLx reads the saved results in `.sqlx/`. After you change a `query!`, regenerate them with the database running and commit the result:

```sh
cargo install sqlx-cli   # once
cargo sqlx prepare
```

With `SQLX_OFFLINE=true`, a query that changed without regenerating `.sqlx/` fails the build.

## License

MIT. See [LICENSE](LICENSE).
