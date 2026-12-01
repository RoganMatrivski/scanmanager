# syntax=docker/dockerfile:1
#
# Images for the scanmanager client and worker. Build from the repo root:
#
#   docker build -f docker/Dockerfile --target client -t scanmanager-client .
#   docker build -f docker/Dockerfile --target worker -t scanmanager-worker .
#
# or use docker/compose.example.yml.

FROM rust:1-trixie AS build
WORKDIR /src
COPY . .
# Cache mounts keep the registry and build output between builds; the
# binaries are copied out because the target dir isn't part of the image.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked -p scanmanager-client -p scanmanager-worker \
    && mkdir -p /out \
    && cp target/release/scanmanager-client target/release/scanmanager-worker /out/

FROM debian:trixie-slim AS runtime
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && mkdir -p /data
# Machine key, last settings from the manager (and the client's blob store)
ENV SCANMANAGER_STATE_DIR=/data
VOLUME /data
# Starts as root only to hand /data to PUID:PGID (default 10001:10001), then
# runs the program as that user; see entrypoint.sh.
COPY --chmod=755 docker/entrypoint.sh /usr/local/bin/entrypoint.sh

FROM runtime AS client
COPY --from=build /out/scanmanager-client /usr/local/bin/
# The scanner's folder; done/ and failed/ are created inside it
ENV WATCH_DIR=/scans
ENTRYPOINT ["entrypoint.sh", "scanmanager-client", "-v"]
CMD ["run"]

FROM runtime AS worker
COPY --from=build /out/scanmanager-worker /usr/local/bin/
ENTRYPOINT ["entrypoint.sh", "scanmanager-worker", "-v"]
CMD ["work"]
