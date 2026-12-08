# syntax=docker/dockerfile:1
FROM rust:1-slim-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY migrations ./migrations
COPY skills ./skills
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked && cp target/release/nutriledger /nutriledger

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates tzdata \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --home-dir /data nutriledger \
    && mkdir -p /data && chown nutriledger /data
COPY --from=build /nutriledger /usr/local/bin/nutriledger
USER nutriledger
ENV NUTRILEDGER_DATABASE=/data/nutriledger.db \
    NUTRILEDGER_BIND=0.0.0.0:8080
VOLUME /data
EXPOSE 8080
HEALTHCHECK --interval=30s --timeout=5s CMD ["nutriledger", "healthcheck"]
ENTRYPOINT ["nutriledger"]
CMD ["serve"]
