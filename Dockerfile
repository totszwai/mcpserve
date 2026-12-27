# Build the headless mcpserve binary.
FROM rust:1-bookworm AS build
WORKDIR /src
COPY . .
RUN cargo build --release --locked -p mcpserve

# Runtime: Debian slim with uv/uvx and Python, so Python MCP servers run out of the box.
FROM debian:bookworm-slim
COPY --from=ghcr.io/astral-sh/uv:0.9 /uv /uvx /usr/local/bin/
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates git python3 \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --home-dir /data --no-create-home mcpserve \
    && mkdir -p /data \
    && chown mcpserve /data
COPY --from=build /src/target/release/mcpserve /usr/local/bin/mcpserve
COPY docker-entrypoint.sh /usr/local/bin/docker-entrypoint.sh

# config.toml, mcpserve.log and the uv cache live in /data.
ENV HOME=/data UV_CACHE_DIR=/data/.cache/uv MCPSERVE_UI=1
VOLUME /data
EXPOSE 39017
USER mcpserve
HEALTHCHECK --interval=30s --timeout=5s --start-period=20s \
    CMD ["bash", "-c", "exec 3<>/dev/tcp/127.0.0.1/39017"]
ENTRYPOINT ["docker-entrypoint.sh"]
