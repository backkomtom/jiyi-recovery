# 原生构建。可通过 BUILDER_IMAGE 指定含 Rust 与 dpkg 的目标架构镜像。
ARG BUILDER_IMAGE=rust:1.97.1-bookworm
FROM ${BUILDER_IMAGE} AS build
WORKDIR /src
ENV CARGO_TARGET_DIR=/build/target
COPY . .
RUN cargo build --release --locked --bin jiyi-recovery --bin jiyi-recover --bin jiyi-device --bin xtask
RUN /build/target/release/xtask all --arch "$(dpkg --print-architecture)" --output-dir /out
FROM scratch AS export
COPY --from=build /out/ /
