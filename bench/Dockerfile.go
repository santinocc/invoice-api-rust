# The Go service, built from its own repository without changing it.
# Build context: the root of the Go repository (see bench/compose.yml).
FROM golang:1.27.4-alpine AS build
WORKDIR /src
COPY go.mod go.sum ./
RUN go mod download
COPY . .
RUN CGO_ENABLED=0 go build -o /out/server ./cmd/server

FROM debian:trixie-20261104-slim
COPY --from=build /out/server /usr/local/bin/server
USER nobody
CMD ["server"]
