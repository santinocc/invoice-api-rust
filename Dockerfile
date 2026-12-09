# The service as a container image: docker build -t invoice-api-rust .
# Two stages: the first has the compiler and builds the program, the second is a small
# image that has only the program.
FROM rust:1.99.0-slim-trixie AS build
WORKDIR /src
COPY . .
# The queries were checked at development time and saved in .sqlx, so no database is needed here.
ENV SQLX_OFFLINE=true
RUN cargo build --release --locked --bin invoice-api-rust

FROM debian:trixie-20261104-slim
COPY --from=build /src/target/release/invoice-api-rust /usr/local/bin/invoice-api-rust
# Not root: the program only needs to open ports above 1024.
USER nobody
# HTTP, gRPC and the metrics page. DATABASE_URL must be set when the container starts;
# everything else (see .env.example) is optional.
EXPOSE 8080 50051 9100
CMD ["invoice-api-rust"]
