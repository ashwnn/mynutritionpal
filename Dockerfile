# syntax=docker/dockerfile:1
FROM rust:1-slim-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY migrations ./migrations
COPY skills ./skills
COPY assets ./assets
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked && cp target/release/mynutritionpal /mynutritionpal

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates tzdata \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --home-dir /data mynutritionpal \
    && mkdir -p /data && chown mynutritionpal /data
COPY --from=build /mynutritionpal /usr/local/bin/mynutritionpal
USER mynutritionpal
ENV MYNUTRITIONPAL_DATABASE=/data/mynutritionpal.db \
    MYNUTRITIONPAL_BIND=0.0.0.0:8080
VOLUME /data
EXPOSE 8080
HEALTHCHECK --interval=30s --timeout=5s CMD ["mynutritionpal", "healthcheck"]
ENTRYPOINT ["mynutritionpal"]
CMD ["serve"]
