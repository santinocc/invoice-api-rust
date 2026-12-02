# invoice-api-rust

An invoice API written in Rust, built as a learning project. It is a port of my [Go invoice API](https://github.com/santinocc/invoice-api): the same database tables, the same HTTP endpoints and the same rules, so the two services can be compared fairly at the end, with a short written benchmark.

This is a learning project, built with guidance from Claude Code. The assistant sets up the boilerplate (the project, CI, Docker), explains each concept and reviews my work. I write the core pieces myself.

## Status

Stages 0 and 1 of 8 are finished. This list shows only what is actually done.

- [x] A Cargo project with the compiler pinned (Rust 1.99.0), and CI that runs `cargo fmt --check`, `cargo clippy` and `cargo test`
- [x] A local environment in Docker Compose: PostgreSQL, Redis and Jaeger (a trace viewer)
- [x] The database schema, copied from the Go project as the first SQLx migration
- [x] Stage 1, the domain rules in plain Rust with 41 unit tests, no web framework yet:
  - tax per rate, rounded down once per rate, as in the Go service
  - invoice validation, with the same error messages and the same order of checks
  - strict `YYYY-MM-DD` dates, using the `time` crate
  - reconcile: matching bank transactions to invoices by amount, then by vendor, with two passes so a double claim is ambiguous
  - validation of the reconcile request (1 to 1000 transactions, unique ids, positive amounts, valid dates)

Not done yet:

- [ ] Stage 2: the HTTP API (Axum) and PostgreSQL (SQLx)
- [ ] Stage 3: a background worker and graceful shutdown (Tokio)
- [ ] Stage 4: one gRPC endpoint (Tonic)
- [ ] Stage 5: JWT with roles, and Redis for a cache and a rate limiter
- [ ] Stage 6: logs, metrics (Prometheus) and traces (OpenTelemetry, viewed in Jaeger)
- [ ] Stage 7: the Go-vs-Rust benchmark
- [ ] Stage 8: README with a diagram, a "what I learned coming from Java and Go" note, Docker image

Left out on purpose: Kubernetes (I did it in another project), updating or deleting invoices (the Go service does not have them either).

## Requirements

- Docker with Docker Compose
- Rust 1.99.0. The version is pinned in `rust-toolchain.toml`, so `rustup` installs it when you first run `cargo`.

## Run

```sh
docker compose up -d --wait
cargo run
```

The services use these local ports: PostgreSQL 5434, Redis 6380, Jaeger UI 16686 (<http://localhost:16686>), and 4317 and 4318 for traces. The PostgreSQL port differs from the Go project's (5432) so both can run together. Copy `.env.example` to `.env` for the settings.

## Test

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

## License

MIT. See [LICENSE](LICENSE).
