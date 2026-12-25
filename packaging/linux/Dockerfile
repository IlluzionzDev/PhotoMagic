# Builds PhotoMagic for Linux, and runs its self-test without a screen or a
# graphics chip. Debian 12 is the oldest system that ONNX Runtime works on, so what
# is built here also runs on anything newer.
FROM debian:bookworm-slim

RUN apt-get update && apt-get install -y --no-install-recommends \
        build-essential ca-certificates curl file pkg-config nasm \
        libfontconfig-dev libxkbcommon-dev libwayland-dev \
        fonts-dejavu-core libx11-xcb1 libxcursor1 libxi6 libxkbcommon-x11-0 libxrandr2 \
        mesa-vulkan-drivers vulkan-tools xauth xvfb \
    && rm -rf /var/lib/apt/lists/*

ENV RUSTUP_HOME=/opt/rustup CARGO_HOME=/opt/cargo PATH=/opt/cargo/bin:$PATH
RUN curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain stable

ENV CARGO_TARGET_DIR=/build/target XDG_CACHE_HOME=/build/cache
WORKDIR /src
