FROM node:24-slim AS frontend-builder
WORKDIR /app/frontend
COPY frontend/package*.json ./
RUN npm ci
COPY frontend/ ./
ARG APP_VERSION
ENV VITE_APP_VERSION=$APP_VERSION
RUN npm run build

FROM rust:1-trixie AS backend-builder
WORKDIR /app
COPY Cargo.toml Cargo.lock build.rs ./
COPY assets ./assets
COPY db ./db
COPY src ./src
RUN cargo build --release

FROM debian:trixie-slim
LABEL org.opencontainers.image.licenses="AGPL-3.0-or-later"
RUN apt-get update && apt-get install -y ca-certificates && rm -rf /var/lib/apt/lists/*
WORKDIR /app
COPY LICENSE /app/LICENSE
COPY --from=backend-builder /app/target/release/golinks /app/golinks
COPY --from=frontend-builder /app/frontend/dist/index.html /app/public/index.html

ENV GOLINKS_DB_ENGINE=sqlite
ENV GOLINKS_DB_PATH=/data/golinks.db
ENV GOLINKS_ADDR=0.0.0.0:8080
ENV GOLINKS_SECURE_COOKIE=true

EXPOSE 8080
ENTRYPOINT ["/app/golinks"]
