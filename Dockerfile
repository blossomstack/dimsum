FROM rust:1-slim-trixie AS build
WORKDIR /src
COPY server/Cargo.toml server/Cargo.lock ./
COPY server/dimsum-core/Cargo.toml dimsum-core/
COPY server/dimsum-media-worker/Cargo.toml dimsum-media-worker/
COPY server/dimsum/Cargo.toml dimsum/
RUN mkdir dimsum-core/src dimsum-media-worker/src dimsum/src \
    && touch dimsum-core/src/lib.rs dimsum-media-worker/src/lib.rs \
    && echo 'fn main() {}' > dimsum-media-worker/src/main.rs \
    && echo 'fn main() {}' > dimsum/src/main.rs \
    && cargo build --release -p dimsum \
    && rm -rf dimsum-core/src dimsum-media-worker/src dimsum/src
COPY server/dimsum-core/src dimsum-core/src
COPY server/dimsum-media-worker/src dimsum-media-worker/src
COPY server/dimsum/src dimsum/src
RUN touch dimsum-core/src/lib.rs dimsum-media-worker/src/lib.rs dimsum/src/main.rs && cargo build --release -p dimsum

FROM debian:trixie-slim
# ffmpeg plus the VAAPI drivers for AMD (mesa) and Intel GPUs.
RUN set -eux; \
    apt-get update; \
    extra=""; [ "$(dpkg --print-architecture)" = amd64 ] && extra="intel-media-va-driver"; \
    apt-get install -y --no-install-recommends ffmpeg mesa-va-drivers vainfo ca-certificates $extra; \
    rm -rf /var/lib/apt/lists/*
COPY --from=build /src/target/release/dimsum /usr/local/bin/dimsum
ENV DIMSUM_CONFIG=/config/dimsum.json
EXPOSE 8096
VOLUME ["/config", "/data"]
CMD ["dimsum"]
