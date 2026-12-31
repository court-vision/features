# The features service: Court Vision's optimizers in Rust (optimizer/), on HiGHS 1.15 built from
# source, with the pricing engine (engine/), the league math (fantasy/) and what stands between them
# (sport/, basketball/, football/, baseball/) linked in as libraries. The Go lineup generator
# (lineup-generation/) stays in the repo as a relic and is not built.
FROM rust:1.97-slim-trixie AS builder

# HiGHS is C++ built with cmake; bindgen needs libclang.
RUN apt-get update \
    && apt-get install -y --no-install-recommends cmake make g++ clang libclang-dev \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /app/optimizer

# Dependencies first (HiGHS takes a couple of minutes), so a change to the source alone reuses them.
# The other crates are path dependencies (../engine, ../sport and so on), so their manifests come in
# with stub libraries too.
COPY optimizer/Cargo.toml optimizer/Cargo.lock ./
COPY engine/Cargo.toml ../engine/
COPY sport/Cargo.toml ../sport/
COPY basketball/Cargo.toml ../basketball/
COPY football/Cargo.toml ../football/
COPY baseball/Cargo.toml ../baseball/
COPY fantasy/Cargo.toml ../fantasy/
RUN mkdir src ../engine/src ../sport/src ../basketball/src ../football/src ../baseball/src ../fantasy/src && echo 'fn main() {}' > src/main.rs \
    && touch src/lib.rs ../engine/src/lib.rs ../sport/src/lib.rs ../basketball/src/lib.rs ../football/src/lib.rs ../baseball/src/lib.rs ../fantasy/src/lib.rs \
    && cargo build --release --locked && rm -rf src ../engine/src ../sport/src ../basketball/src ../football/src ../baseball/src ../fantasy/src

COPY engine/src ../engine/src
COPY engine/coefficients ../engine/coefficients
COPY engine/experiments ../engine/experiments
COPY sport/src ../sport/src
COPY sport/sports.json ../sport/
COPY basketball/src ../basketball/src
COPY football/src ../football/src
COPY football/coefficients ../football/coefficients
COPY baseball/src ../baseball/src
COPY baseball/coefficients ../baseball/coefficients
COPY fantasy/src ../fantasy/src
COPY optimizer/src ./src
RUN touch src/main.rs src/lib.rs ../engine/src/lib.rs ../sport/src/lib.rs ../basketball/src/lib.rs ../football/src/lib.rs ../baseball/src/lib.rs ../fantasy/src/lib.rs \
    && cargo build --release --locked

FROM debian:trixie-slim

COPY --from=builder /app/optimizer/target/release/optimizer /usr/local/bin/optimizer

# The api calls port 8080 on the private network (FEATURES_SERVER_ENDPOINT); the service also
# listens on Railway's PORT when that is another, for the healthcheck.
EXPOSE 8080

CMD ["optimizer"]
