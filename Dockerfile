# syntax=docker/dockerfile:1
# 构建和运行统一使用 Bookworm，Rust 版本与 rust-toolchain.toml 一致。
FROM rust:1.99.1-slim-bookworm AS build
WORKDIR /app
ARG TARGETARCH
# 访问 crates.io 较慢时，可传入 CRATES_IO_MIRROR 指定稀疏索引镜像地址；不传则使用官方源。
ARG CRATES_IO_MIRROR=""
RUN if [ -n "$CRATES_IO_MIRROR" ]; then \
        printf '[source.crates-io]\nreplace-with = "mirror"\n\n[source.mirror]\nregistry = "sparse+%s"\n' "$CRATES_IO_MIRROR" \
            > "${CARGO_HOME}/config.toml"; \
    fi
COPY Cargo.toml Cargo.lock build.rs rust-toolchain.toml ./
COPY migrations ./migrations
COPY src ./src
RUN --mount=type=cache,id=south-admin-cargo-registry,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,id=south-admin-target-${TARGETARCH},target=/app/target,sharing=locked \
    cargo build --release --locked \
    && install -Dm755 target/release/south-admin-rust /out/south-admin-rust

# 运行阶段：只保留可执行文件，使用非 root 用户运行。
FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --no-create-home app
WORKDIR /app
COPY --from=build /out/south-admin-rust /usr/local/bin/south-admin-rust
# 容器内需监听所有网卡，Nginx 等其他容器才能通过容器名访问。
ENV BIND_ADDR=0.0.0.0:8000
USER app
EXPOSE 8000
# config.yaml 由部署时挂载到 /app/config.yaml。
CMD ["south-admin-rust"]
