# Home Assistant add-on image for nep-gw. Build from the REPOSITORY ROOT
# (it compiles the workspace), e.g.:
#   docker build -f ha-addon/Dockerfile --build-arg BUILD_ARCH=amd64 .
# CI builds it for amd64 and aarch64 and publishes it as the image named in
# ha-addon/config.yaml; the Supervisor pulls that rather than building here.

# Stage 1: same static musl build as the main Dockerfile.
FROM rust:1-alpine AS builder
RUN apk add --no-cache musl-dev
WORKDIR /app
COPY . .
RUN cargo build --release --locked --bin nep-gw

# Stage 2: Home Assistant base image (Alpine + s6-overlay + bashio).
FROM ghcr.io/home-assistant/base:3.24

ARG BUILD_ARCH=amd64
ARG BUILD_VERSION=dev

COPY --from=builder /app/target/release/nep-gw /usr/bin/nep-gw
COPY ha-addon/run.sh /run.sh
RUN chmod a+x /run.sh

LABEL \
    io.hass.type="app" \
    io.hass.arch="${BUILD_ARCH}" \
    io.hass.version="${BUILD_VERSION}" \
    org.opencontainers.image.title="NEP Local Gateway" \
    org.opencontainers.image.source="https://github.com/valdisrigdon/nep-local-gw" \
    org.opencontainers.image.licenses="GPL-3.0"

CMD ["/run.sh"]
