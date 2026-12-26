FROM rust:1.78 AS builder
WORKDIR /app
COPY Cargo.toml Cargo.lock ./
COPY migrations ./migrations
COPY config.example.toml ./
COPY src ./src
RUN cargo build --release --locked

FROM gcr.io/distroless/cc-debian12
COPY --from=builder /app/target/release/ember /usr/local/bin/ember
USER nonroot:nonroot
EXPOSE 8080
ENTRYPOINT ["/usr/local/bin/ember", "serve", "--bind", "0.0.0.0:8080"]
