# ---- build ----
FROM rust:1.100-slim AS build
WORKDIR /app

COPY Cargo.toml Cargo.lock* ./
RUN mkdir -p src && printf 'fn main() {}' > src/main.rs \
    && cargo build --release \
    && rm -rf src

COPY . .
RUN cargo build --release

# ---- runtime ----
FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /app
COPY --from=build /app/target/release/teraplay /usr/local/bin/teraplay
COPY web ./web

ENV TERAPLAY_ADDR=0.0.0.0:8787 \
    TERAPLAY_WEB=/app/web \
    RUST_LOG=teraplay=info

EXPOSE 8787
CMD ["teraplay"]
