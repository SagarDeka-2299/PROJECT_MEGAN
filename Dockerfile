# syntax=docker/dockerfile:1
#
# VESPER server image: vesper-portal (sign-in, one vesperd per user) + vesperd
# (web door + WebRTC calls), ONNX Runtime and the models, on Debian slim.
#
#   docker build -t vesper .
#   docker run -d -p 8080:8080 -p 40000-40100:40000-40100/udp -v vesper-data:/data vesper
#
# See docker-compose.yml and deploy/docker-entrypoint.sh for the settings.

# ── 1. The web app (web/app → web/dist/index.html), when it exists ───────────
FROM node:26-bookworm-slim AS web
WORKDIR /src/web
COPY web/ ./
# hadolint ignore=DL3003
RUN --mount=type=cache,target=/root/.npm,sharing=locked \
    mkdir -p dist; \
    if [ -f app/package.json ]; then \
      cd app && npm ci --no-audit --no-fund && npm run build && test -s ../dist/index.html; \
    else \
      echo "web/app not found: the classic web/index.html is embedded"; \
    fi

# ── 2. The Rust build ─────────────────────────────────────────────────────────
FROM rust:1-bookworm AS build
RUN apt-get update \
 && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
      build-essential pkg-config libasound2-dev cmake \
 && rm -rf /var/lib/apt/lists/*
# No sccache in here (.cargo/config.toml asks for it); the build scripts fetch
# ONNX Runtime + the models (size + SHA-256 checked) into /models.
ENV RUSTC_WRAPPER="" \
    VESPER_MODEL_CACHE_DIR=/models \
    CARGO_TERM_COLOR=always
WORKDIR /src
COPY . .
# vesper-web embeds web/dist/index.html when it is there: build it first.
COPY --from=web /src/web/dist/ web/dist/
# rust-toolchain.toml says `stable`; use the image's own (stable) toolchain
# instead of letting rustup download another copy.
RUN --mount=type=cache,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,target=/usr/local/cargo/git,sharing=locked \
    --mount=type=cache,target=/src/target,sharing=locked \
    export RUSTUP_TOOLCHAIN="${RUST_VERSION:-stable}" \
 && cargo build --release --locked -p vesperd --no-default-features --features remote,webrtc-calls \
 && cargo build --release --locked -p vesper-portal \
 && mkdir -p /out \
 && cp target/release/vesperd target/release/vesper-portal /out/ \
 && find /models -name '*.partial' -delete \
 && test -n "$(find /models/onnxruntime -name 'libonnxruntime.so*' -print -quit)"

# ── 3. Runtime ────────────────────────────────────────────────────────────────
FROM debian:bookworm-slim AS runtime
RUN apt-get update \
 && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
      ca-certificates libasound2 tini curl \
 && rm -rf /var/lib/apt/lists/* \
 && groupadd --system --gid 10001 vesper \
 && useradd --system --uid 10001 --gid vesper --home-dir /data --no-create-home --shell /usr/sbin/nologin vesper \
 && mkdir -p /data \
 && chown vesper:vesper /data

COPY --from=build /out/ /opt/vesper/bin/
# The binaries look in <exe dir>/models/ (ONNX Runtime, CAM++, VoxLock, fillers).
COPY --from=build /models/ /opt/vesper/bin/models/
COPY config.example.toml /opt/vesper/config.example.toml
COPY --chmod=0755 deploy/docker-entrypoint.sh /opt/vesper/docker-entrypoint.sh

ENV PATH=/opt/vesper/bin:$PATH \
    HOME=/data \
    VESPER_MODE=portal \
    VESPER_MODEL_DIR=/opt/vesper/bin/models \
    VESPER_PORTAL_LISTEN=0.0.0.0:8080 \
    VESPER_PORTAL_HOME=/data/portal \
    VESPER_PORTAL_CONFIG=/data/config.toml \
    VESPER_PORTAL_VESPERD=/opt/vesper/bin/vesperd

LABEL org.opencontainers.image.title="VESPER" \
      org.opencontainers.image.description="Real-time voice agent: sign-in portal + vesperd" \
      org.opencontainers.image.licenses="MIT"

# Numeric, so runtimes can tell it is not root (runAsNonRoot).
USER 10001:10001
WORKDIR /data
VOLUME ["/data"]
# The portal (HTTP; put HTTPS in front) and WebRTC media (UDP; match
# [webrtc] port_min / port_max in config.toml).
EXPOSE 8080/tcp 40000-40100/udp

HEALTHCHECK --interval=30s --timeout=5s --start-period=30s --retries=3 \
  CMD ["/opt/vesper/docker-entrypoint.sh", "healthcheck"]

ENTRYPOINT ["/usr/bin/tini", "--", "/opt/vesper/docker-entrypoint.sh"]
CMD []
