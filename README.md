# invoice-api-rust

An invoice API written in Rust, built as a learning project. It is a port of my [Go invoice API](https://github.com/santinocc/invoice-api): the same database tables, the same HTTP endpoints and the same rules, so the two services can be compared fairly at the end, with a short written benchmark.

This is a learning project, built with guidance from Claude Code. The assistant sets up the boilerplate (the project, CI, Docker), explains each concept and reviews my work. I write the core pieces myself.

## Status

Stages 0 to 4 of 8 are finished. This list shows only what is actually done.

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
- [x] 129 tests: 89 unit tests, 16 API tests (the whole app, with a real database), 7 gRPC tests (the service directly, and over a real port with the generated client), 2 shutdown tests, 10 store tests and 5 worker tests. Each database test creates its own throwaway database. CI runs them against a PostgreSQL service.

Not done yet:

- [ ] Stage 5: JWT with roles, and Redis for a cache and a rate limiter
- [ ] Stage 6: logs, metrics (Prometheus) and traces (OpenTelemetry, viewed in Jaeger)
- [ ] Stage 7: the Go-vs-Rust benchmark
- [ ] Stage 8: README with a diagram, a "what I learned coming from Java and Go" note, Docker image

Left out on purpose: Kubernetes (I did it in another project), updating or deleting invoices (the Go service does not have them either).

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

`GRPC_PORT` (default 50051) is the gRPC port.

To stop it, press Ctrl-C or send SIGTERM: both servers finish the requests in flight, then the worker stops, then the program exits.

A quick try:

```sh
curl -s -X POST localhost:8080/invoices -d '{"vendor":"Example Supplies","issue_date":"2026-11-01","due_date":"2026-11-30","items":[{"description":"Rice","quantity":2,"unit_price":540,"tax_rate":8}]}'
curl -s 'localhost:8080/invoices?limit=5'
```

The services use these local ports: PostgreSQL 5434, Redis 6380, Jaeger UI 16686 (<http://localhost:16686>), and 4317 and 4318 for traces. The PostgreSQL port differs from the Go project's (5432) so both can run together. The settings are in `.env.example`.

## Test

The database tests need the PostgreSQL container from `docker compose up` and `DATABASE_URL` set as above.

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
