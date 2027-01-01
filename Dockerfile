FROM rust:1.101-bookworm AS build
WORKDIR /app
COPY Cargo.toml Cargo.lock ./
COPY src ./src
RUN cargo build --locked --release

FROM debian:bookworm-slim
WORKDIR /app
COPY --from=build /app/target/release/whoop-mcp-rs /usr/local/bin/whoop-mcp-rs
USER 1000:1000
ENTRYPOINT ["whoop-mcp-rs"]
CMD ["http"]
