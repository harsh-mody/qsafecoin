# syntax=docker/dockerfile:1
# Public seed node for QSafe Coin. Build:  docker build -t qsafecoin .
# Run:    docker run -d --name seed -p 8333:8333 -v qsafecoin-data:/data qsafecoin

FROM rust:1-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock rustfmt.toml ./
COPY src ./src
COPY ui ./ui
COPY network ./network
RUN cargo build --release --locked

FROM debian:bookworm-slim
RUN useradd --system --create-home --uid 10001 qsafecoin \
 && mkdir /data && chown qsafecoin /data
COPY --from=build /src/target/release/qsafecoin /usr/local/bin/qsafecoin
USER qsafecoin
VOLUME /data
EXPOSE 8333
ENTRYPOINT ["qsafecoin"]
# A public seed: no wallet, no mining, admin endpoints disabled. Override the command to run anything else.
CMD ["seed", "--listen", "0.0.0.0:8333", "--home", "/data"]
