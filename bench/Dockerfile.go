# The Go service, built from its own repository without changing it.
# Build context: the root of the Go repository (see bench/compose.yml).
FROM golang:1.27.4-alpine AS build
WORKDIR /src
COPY go.mod go.sum ./
RUN go mod download
COPY . .
# POOL=0 builds the Go service exactly as it is. With POOL=10 the pool of database connections is
# limited to 10 (open and idle), like the Rust service, by adding two lines while the image is built.
# The Go repository itself is not changed. The build fails if the lines did not go in.
ARG POOL=0
RUN if [ "$POOL" != "0" ]; then \
      sed -i "s|return db, nil|db.SetMaxOpenConns($POOL)\n\tdb.SetMaxIdleConns($POOL)\n\treturn db, nil|" internal/postgres/store.go \
      && grep -c "SetMaxIdleConns($POOL)" internal/postgres/store.go; \
    fi
RUN CGO_ENABLED=0 go build -o /out/server ./cmd/server

FROM debian:trixie-20261104-slim
COPY --from=build /out/server /usr/local/bin/server
USER nobody
CMD ["server"]
