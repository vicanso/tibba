# syntax=docker/dockerfile:1
# 多阶段：Rust 编译 → debian-slim 运行时

FROM rust:1.98.1 AS builder
ARG GIT_COMMIT_ID
WORKDIR /tibba

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/*

COPY . .

RUN echo "$GIT_COMMIT_ID" | cut -c1-7 > configs/commit_id.txt \
    && make release \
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
