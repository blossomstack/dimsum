FROM rust:1-slim-trixie AS build
WORKDIR /src
COPY server/Cargo.toml server/Cargo.lock ./
RUN mkdir src && echo 'fn main() {}' > src/main.rs && cargo build --release && rm -rf src
COPY server/src ./src
RUN touch src/main.rs && cargo build --release

FROM debian:trixie-slim
# ffmpeg plus the VAAPI drivers for AMD (mesa) and Intel GPUs.
RUN set -eux; \
    apt-get update; \
    extra=""; [ "$(dpkg --print-architecture)" = amd64 ] && extra="intel-media-va-driver"; \
    apt-get install -y --no-install-recommends ffmpeg mesa-va-drivers vainfo ca-certificates $extra; \
    rm -rf /var/lib/apt/lists/*
COPY --from=build /src/target/release/dimsum /usr/local/bin/dimsum
ENV DIMSUM_CONFIG=/config/dimsum.toml
EXPOSE 8096
VOLUME ["/config", "/data"]
CMD ["dimsum"]
