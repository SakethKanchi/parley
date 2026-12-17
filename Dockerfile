# syntax=docker/dockerfile:1
# 1) Build Parley (the dashboard's templates and assets are embedded in the binary)
FROM rust:1.89.0-bookworm AS build
WORKDIR /app
RUN apt-get update && apt-get install -y --no-install-recommends \
      libopus-dev pkg-config \
    && rm -rf /var/lib/apt/lists/*
COPY Cargo.toml Cargo.lock ./
COPY crates/ ./crates/
COPY stt_sidecar/models.json ./stt_sidecar/models.json
RUN CARGO_BUILD_JOBS=2 cargo build --release --locked -p parley

# 2) Runtime
FROM debian:bookworm-slim AS runtime
WORKDIR /app
RUN apt-get update && apt-get install -y --no-install-recommends \
      ca-certificates libopus0 \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --gid 1000 parley \
    && useradd --uid 1000 --gid 1000 parley \
    && install -d -o parley -g parley /data
COPY --from=build /app/target/release/parley /usr/local/bin/parley

# Persistent data (sqlite db + per-meeting audio) lives here.
ENV DATA_DIR=/data
USER 1000:1000
VOLUME ["/data"]

# Web dashboard (enabled by default in the container). Bind localhost by default
# so a bare `docker run -p 3000:3000` doesn't expose the dashboard on all
# interfaces. docker-compose overrides WEB_UI_HOST=0.0.0.0 because it publishes
# the port on 127.0.0.1 only; set it yourself (behind a TLS proxy) to expose it.
ENV WEB_UI=1 WEB_UI_PORT=3000 WEB_UI_HOST=127.0.0.1
EXPOSE 3000

CMD ["parley"]
