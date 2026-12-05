FROM rust:bookworm AS build
RUN apt-get update \
    && apt-get install -y --no-install-recommends protobuf-compiler \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /app
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
RUN cargo build --locked --release -p timetracker-backend

FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --create-home timetracker
COPY --from=build /app/target/release/timetracker-backend /usr/local/bin/timetracker-backend
USER timetracker
EXPOSE 8080 50051
ENTRYPOINT ["/usr/local/bin/timetracker-backend"]
