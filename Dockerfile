# syntax=docker/dockerfile:1
# 多阶段：admin SPA（可选）→ Rust 编译 → debian-slim 运行时

FROM node:24-alpine AS webbuilder
ARG EMBED_ADMIN=1
WORKDIR /tibba/admin
COPY admin/package.json admin/package-lock.json ./
RUN if [ "$EMBED_ADMIN" = "1" ]; then npm ci --ignore-scripts; fi
COPY admin/ ./
RUN if [ "$EMBED_ADMIN" = "1" ]; then npm run build; else mkdir -p dist; fi

FROM rust:1.98.1 AS builder
ARG GIT_COMMIT_ID
ARG EMBED_ADMIN=1
WORKDIR /tibba

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/*

COPY . .
COPY --from=webbuilder /tibba/admin/dist /tibba/admin/dist

RUN echo "$GIT_COMMIT_ID" | cut -c1-7 > configs/commit_id.txt \
    && if [ "$EMBED_ADMIN" = "1" ]; then cargo build --release --features embed-admin; else cargo build --release; fi \
    && ls -lh target/release/tibba \
    && (strip target/release/tibba || true)

FROM debian:bookworm-slim

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --home-dir /home/tibba --create-home tibba

COPY --from=builder /tibba/target/release/tibba /usr/local/bin/tibba
COPY --from=builder /tibba/entrypoint.sh /entrypoint.sh
RUN chmod +x /entrypoint.sh /usr/local/bin/tibba

USER tibba
ENTRYPOINT ["/entrypoint.sh"]
CMD ["tibba"]
