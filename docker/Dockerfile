# Rustle server image. Copies prebuilt static binaries; it does not compile Rust.
# Build the binaries first (see README "Docker image"), laid out as:
#   dist/amd64/rustle-server   (x86_64-unknown-linux-musl)
#   dist/arm64/rustle-server   (aarch64-unknown-linux-musl)

# The Alpine base image already ships the Mozilla CA bundle.
FROM alpine:3.21 AS certs

FROM scratch
ARG TARGETARCH
COPY --from=certs /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/ca-certificates.crt
COPY dist/${TARGETARCH}/rustle-server /rustle-server

ENV RUSTLE_CONFIG=/config \
    RUSTLE_DOWNLOADS=/downloads \
    RUSTLE_PORT=8760 \
    PUID=99 \
    PGID=100 \
    UMASK=022

VOLUME ["/config", "/downloads"]
EXPOSE 8760
HEALTHCHECK --interval=30s --timeout=10s --start-period=10s \
    CMD ["/rustle-server", "healthcheck"]
ENTRYPOINT ["/rustle-server"]
