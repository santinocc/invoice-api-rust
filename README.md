# invoice-api-rust

An invoice API written in Rust, built as a learning project. It is a port of my [Go invoice API](https://github.com/santinocc/invoice-api): the same database tables, the same HTTP endpoints and the same rules, so the two services can be compared fairly at the end, with a short written benchmark.

This is a learning project, built with guidance from Claude Code. The assistant sets up the boilerplate (the project, CI, Docker), explains each concept and reviews my work. I write the core pieces myself.

## Status

Stages 0 to 6 of 8 are finished. This list shows only what is actually done.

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
- [x] 214 tests: 126 unit tests, 16 API tests (the whole app, with a real database), 9 auth tests, 7 cache tests, 9 rate limiter tests (these need Redis), 7 tests of the other metrics, 8 tests of the request metrics and ids, 5 trace tests (the spans are read from memory, Jaeger is not needed), 10 gRPC tests (the service directly, over a real port with the generated client, and with tokens), 2 shutdown tests, 10 store tests and 5 worker tests. Each database test creates its own throwaway database. CI runs them against PostgreSQL and Redis services.

Not done yet:

- [ ] Stage 7: the Go-vs-Rust benchmark
- [ ] Stage 8: README with a diagram, a "what I learned coming from Java and Go" note, Docker image

Left out on purpose: Kubernetes (I did it in another project), updating or deleting invoices (the Go service does not have them either), a login endpoint (tokens come from `mint_token`), a token bucket limiter (a fixed window is simpler), cache invalidation (invoices never change) and protection against a cache stampede (many requests for one cold key reach the database together), a rate limit on gRPC, and reading `X-Forwarded-For` behind a proxy, a Grafana dashboard (Prometheus has its own page for looking at the numbers), and reading a trace id that a caller sends (nothing calls this service yet).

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
