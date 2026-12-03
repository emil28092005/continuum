FROM node:24-bookworm-slim AS frontend
WORKDIR /build
COPY web/package*.json ./
RUN npm ci --no-audit --no-fund
COPY web/ ./
RUN npm run build

FROM rust:1-bookworm AS backend
WORKDIR /build
COPY Cargo.toml Cargo.lock ./
COPY src/ src/
COPY migrations/ migrations/
COPY prompts/ prompts/
COPY fixtures/ fixtures/
RUN cargo build --locked --release

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* && useradd --system --uid 10001 continuum
WORKDIR /app
COPY --from=backend /build/target/release/continuum /usr/local/bin/continuum
COPY --from=frontend /build/dist /app/web/dist
USER 10001
EXPOSE 8080
ENTRYPOINT ["/usr/local/bin/continuum"]
CMD ["serve"]
