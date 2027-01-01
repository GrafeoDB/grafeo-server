# =============================================================================
# Grafeo Server — Multi-variant Docker build
#
# Build targets:
#   docker build --target gwp      -t grafeo-server:gwp .
#   docker build --target bolt     -t grafeo-server:bolt .
#   docker build --target standard -t grafeo-server:standard .
#   docker build --target full     -t grafeo-server:full .
#
# Default target (no --target) builds "standard".
#
# Tiers (every one includes auth):
#   gwp      : GWP (gRPC), GQL + storage, no HTTP/UI
#   bolt     : Bolt v5, Cypher + storage, no HTTP/UI
#   standard : HTTP + Studio UI + all languages + algos + storage (default)
#   full     : HTTP + GWP + Bolt + Studio + AI + TLS + schemas
#
# The images listen on 0.0.0.0, so they refuse to start without credentials:
# set GRAFEO_AUTH_TOKEN (or GRAFEO_AUTH_USER and GRAFEO_AUTH_PASSWORD), or
# GRAFEO_ALLOW_UNAUTHENTICATED=true to accept unauthenticated access.
# =============================================================================

# --- Stage: Build the web UI ---
FROM node:22-trixie-slim AS ui-builder
WORKDIR /ui
COPY client/package.json client/package-lock.json* ./
RUN if [ -f package-lock.json ]; then npm ci --ignore-scripts; else npm install --ignore-scripts; fi
COPY client/ .
RUN npm run build

# --- Stage: Shared Rust base ---
FROM rust:1.100-slim-trixie AS rust-base
RUN apt-get update && apt-get install -y pkg-config libssl-dev curl g++ cmake protobuf-compiler && rm -rf /var/lib/apt/lists/*
WORKDIR /build
COPY Cargo.toml Cargo.lock build.rs ./
COPY crates/ crates/
COPY src/ src/

# --- Build: gwp (GWP-only, GQL + storage, no HTTP/UI) ---
FROM rust-base AS build-gwp
RUN mkdir -p client/dist && \
    cargo build --release --no-default-features --features "gwp,auth" && \
    strip target/release/grafeo-server

# --- Build: bolt (Bolt v5, Cypher + storage, no HTTP/UI) ---
FROM rust-base AS build-bolt
RUN mkdir -p client/dist && \
    cargo build --release --no-default-features --features "bolt,auth" && \
    strip target/release/grafeo-server

# --- Build: standard (HTTP + Studio UI, all languages, default features) ---
FROM rust-base AS build-standard
COPY --from=ui-builder /ui/dist client/dist/
RUN cargo build --release && \
    strip target/release/grafeo-server

# --- Build: full (HTTP + GWP + Bolt + Studio + AI + auth + TLS + schemas) ---
FROM rust-base AS build-full
COPY --from=ui-builder /ui/dist client/dist/
RUN cargo build --release --features full && \
    strip target/release/grafeo-server

# --- Runtime: GWP wire-protocol-only (a port check for health) ---
FROM debian:trixie-slim AS runtime-gwp
RUN apt-get update && apt-get install -y ca-certificates && rm -rf /var/lib/apt/lists/*
VOLUME /data
# Settings come from the environment, so arguments to `docker run` add to them where a CMD would be replaced
ENV GRAFEO_HOST=0.0.0.0 GRAFEO_DATA_DIR=/data GRAFEO_GWP_PORT=7688
EXPOSE 7688
HEALTHCHECK --interval=30s --timeout=5s --start-period=5s --retries=3 \
    CMD bash -c 'exec 3<>/dev/tcp/127.0.0.1/$GRAFEO_GWP_PORT' || exit 1
ENTRYPOINT ["grafeo-server"]

# --- Runtime: Bolt wire-protocol-only (a port check for health) ---
FROM debian:trixie-slim AS runtime-bolt
RUN apt-get update && apt-get install -y ca-certificates && rm -rf /var/lib/apt/lists/*
VOLUME /data
ENV GRAFEO_HOST=0.0.0.0 GRAFEO_DATA_DIR=/data GRAFEO_BOLT_PORT=7687
EXPOSE 7687
HEALTHCHECK --interval=30s --timeout=5s --start-period=5s --retries=3 \
    CMD bash -c 'exec 3<>/dev/tcp/127.0.0.1/$GRAFEO_BOLT_PORT' || exit 1
ENTRYPOINT ["grafeo-server"]

# --- Runtime: shared HTTP base ---
FROM debian:trixie-slim AS runtime-http
RUN apt-get update && apt-get install -y ca-certificates curl && rm -rf /var/lib/apt/lists/*
VOLUME /data
ENV GRAFEO_HOST=0.0.0.0 GRAFEO_PORT=7474 GRAFEO_DATA_DIR=/data
EXPOSE 7474
# Follows GRAFEO_PORT, and answers over HTTPS when the server has a certificate
HEALTHCHECK --interval=30s --timeout=5s --start-period=5s --retries=3 \
    CMD curl -sf "http://localhost:$GRAFEO_PORT/health" || curl -sfk "https://localhost:$GRAFEO_PORT/health" || exit 1
ENTRYPOINT ["grafeo-server"]

# --- Runtime: full (all ports) ---
FROM debian:trixie-slim AS runtime-full
RUN apt-get update && apt-get install -y ca-certificates curl && rm -rf /var/lib/apt/lists/*
VOLUME /data
# GWP and Bolt open next to HTTP; GRAFEO_GWP=false or GRAFEO_BOLT=false closes one
ENV GRAFEO_HOST=0.0.0.0 GRAFEO_PORT=7474 GRAFEO_DATA_DIR=/data GRAFEO_GWP=true GRAFEO_BOLT=true
EXPOSE 7474 7687 7688
# Follows GRAFEO_PORT, and answers over HTTPS when the server has a certificate
HEALTHCHECK --interval=30s --timeout=5s --start-period=5s --retries=3 \
    CMD curl -sf "http://localhost:$GRAFEO_PORT/health" || curl -sfk "https://localhost:$GRAFEO_PORT/health" || exit 1
ENTRYPOINT ["grafeo-server"]

# --- Final: gwp ---
FROM runtime-gwp AS gwp
COPY --from=build-gwp /build/target/release/grafeo-server /usr/local/bin/grafeo-server
COPY LICENSE NOTICE LICENSE-THIRD-PARTY LICENSE-UNICODE /usr/share/doc/grafeo-server/

# --- Final: bolt ---
FROM runtime-bolt AS bolt
COPY --from=build-bolt /build/target/release/grafeo-server /usr/local/bin/grafeo-server
COPY LICENSE NOTICE LICENSE-THIRD-PARTY LICENSE-UNICODE /usr/share/doc/grafeo-server/

# --- Final: standard ---
FROM runtime-http AS standard
COPY --from=build-standard /build/target/release/grafeo-server /usr/local/bin/grafeo-server
COPY LICENSE NOTICE LICENSE-THIRD-PARTY LICENSE-UNICODE /usr/share/doc/grafeo-server/

# --- Final: full ---
FROM runtime-full AS full
COPY --from=build-full /build/target/release/grafeo-server /usr/local/bin/grafeo-server
COPY LICENSE NOTICE LICENSE-THIRD-PARTY LICENSE-UNICODE /usr/share/doc/grafeo-server/

# Default target is standard
FROM standard
