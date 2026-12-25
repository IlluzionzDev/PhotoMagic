# Builds PhotoMagic for Linux, and runs its self-test without a screen or a
# graphics chip. ONNX Runtime needs the C++ library of GCC 14, and Ubuntu 24.04 is the
# oldest common system that has it. What is built here also runs on anything newer.
FROM ubuntu:24.04

RUN apt-get update && apt-get install -y --no-install-recommends \
        build-essential ca-certificates curl desktop-file-utils file pkg-config nasm xz-utils \
        libfontconfig-dev libxkbcommon-dev libwayland-dev \
        fonts-dejavu-core libx11-xcb1 libxcursor1 libxi6 libxkbcommon-x11-0 libxrandr2 \
        mesa-vulkan-drivers vulkan-tools xauth xvfb \
    && rm -rf /var/lib/apt/lists/*

ENV RUSTUP_HOME=/opt/rustup CARGO_HOME=/opt/cargo PATH=/opt/cargo/bin:$PATH
RUN curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain stable

ENV CARGO_TARGET_DIR=/build/target XDG_CACHE_HOME=/build/cache
WORKDIR /src
