# syntax=docker/dockerfile:1
# Multi-arch: Rust is cross-compiled on the build host (fast); only the slim
# runtime stage runs under emulation for the target architecture.
# cargo-chef compiles the dependencies in their own layer, so CI rebuilds them
# only when Cargo.toml or Cargo.lock change, not on every source edit.
FROM --platform=$BUILDPLATFORM lukemathwalker/cargo-chef:latest-rust-1-trixie AS chef
WORKDIR /src

FROM chef AS planner
COPY . .
RUN cargo chef prepare --recipe-path recipe.json

FROM chef AS build
ARG TARGETARCH
RUN case "$TARGETARCH" in \
      amd64) echo x86_64-unknown-linux-gnu > /target; apt-get update && apt-get install -y --no-install-recommends gcc-x86-64-linux-gnu libc6-dev-amd64-cross ;; \
      arm64) echo aarch64-unknown-linux-gnu > /target; apt-get update && apt-get install -y --no-install-recommends gcc-aarch64-linux-gnu libc6-dev-arm64-cross ;; \
      *) echo "unsupported arch $TARGETARCH" && exit 1 ;; \
    esac && rustup target add "$(cat /target)" && rm -rf /var/lib/apt/lists/*
ENV CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER=x86_64-linux-gnu-gcc \
    CC_x86_64_unknown_linux_gnu=x86_64-linux-gnu-gcc \
    CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc \
    CC_aarch64_unknown_linux_gnu=aarch64-linux-gnu-gcc
COPY --from=planner /src/recipe.json recipe.json
RUN cargo chef cook --release --locked --target "$(cat /target)" --recipe-path recipe.json
COPY . .
RUN cargo build --release --locked --target "$(cat /target)" \
    && cp "target/$(cat /target)/release/daily-printed" /daily-printed

FROM debian:trixie-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends cups-client ca-certificates tzdata \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --home-dir /data --create-home daily
COPY --from=build /daily-printed /usr/local/bin/daily-printed
USER daily
ENV DAILY_PRINTED_DATA_DIR=/data \
    DAILY_PRINTED_BIND=0.0.0.0:8080
VOLUME /data
EXPOSE 8080
ENTRYPOINT ["daily-printed"]
CMD ["serve"]
