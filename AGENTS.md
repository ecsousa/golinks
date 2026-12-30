# AGENTS.md

Instructions and conventions for AI agents working in this repository.

## Project Overview

`golinks` is a self-hosted "go links" HTTP redirect service written in **Rust (Axum + Tokio)** with a **React (Vite)** management UI bundled into a single HTML file.

## Repository Layout

- `LICENSE` — Verbatim GNU Affero General Public License v3.0 text (`AGPL-3.0-or-later`).
- `Cargo.toml` / `Cargo.lock` — Rust binary crate (`edition = "2024"`, `license = "AGPL-3.0-or-later"`, `sqlx` with `sqlite`, `postgres`, and `tls-rustls-ring-webpki`; `openidconnect` + `reqwest` with `rustls-tls` and no OpenSSL).
- `build.rs` — Build script scanning `db/sqlite/` and `db/postgres/` (`full_schema.sql` + `migration_vXXXXXXX.sql` with matching versions across engines) and generating `$OUT_DIR/embedded_db.rs`.
- `db/sqlite/` & `db/postgres/` — Full database schemas (`schema_migration`, `users`, `links`, `tags`, `link_tags`, `link_grams`, `user_config`; `users.user_name VARCHAR(255)`, `users.access_secret VARCHAR(64)`, `links.is_parametrized BOOLEAN NOT NULL` included in `UNIQUE (user_id, link_keyword, is_parametrized)`) and incremental migrations (`migration_v0000002.sql`–`migration_v0000008.sql`) embedded at compile time; PostgreSQL tables live in the `golinks` schema.
- `src/main.rs` — Axum router with `/` UI + OIDC callback, `/g` search/redirect, `/o` OpenSearch XML, `/s` OpenSearch suggestions, `/a/*` JSON APIs (`getLinks`, `getConfig`, `login`, `saveLink`, `deleteLink`, `saveConfig`), auth-aware fallback (`404` authenticated, OIDC redirect or `401` unauthenticated), sliding-window JWT authentication, redirect/URL-encoding logic (plus per-user fallback search URL on misses, or redirect to `/#/edit/<keyword>` when unset), embedded `/favicon.ico` and `/favicon.png` handlers, security-header middleware, and integration tests.
- `src/opensearch.rs` — Public origin inference (`GOLINKS_PUBLIC_URL` override → `X-Forwarded-Proto`/`X-Forwarded-Host` → `Host`), OpenSearch XML rendering (pointing search to `{origin}/g?q={searchTerms}` and suggestions to `{origin}/s?q={searchTerms}` with optional per-user `access_secret` `s` param), HTML discovery-link rewriting (`inject_opensearch_discovery_url` rewriting `href="/o"` to `{origin}/o[?s=<secret>]`), upstream suggestion fetching (`reqwest` with 1.5s timeout), and case-insensitive go-link + upstream suggestion blending.
- `src/similarity.rs` — Bigram extraction (`extract_bigrams`), Damerau-Levenshtein distance (`damerau_levenshtein`), and OpenSearch autocomplete keyword ranking (`rank_autocomplete_keywords`).
- `src/db/mod.rs` — `Database` connection pool wrapper (`SqlitePool` / `PgPool`), `sync_user`, `get_or_create_user`, `ensure_user_access_secret`, `get_user_by_access_secret`, user lookup, `user_id`-scoped link CRUD queries (maintaining `link_grams`), per-user config (`get_user_config`, `save_user_config`), and DB-indexed candidate lookup (`find_similar_link_candidates`).
- `src/db/config.rs` — Environment variable parsing (`AppConfig`, `AuthConfig`, `OidcConfig`, `DbConfig`, `DbEngine`).
- `src/db/migrations.rs` — Embedded schema bootstrap and incremental migration runner (`schema_migration` tracking, PostgreSQL advisory lock `pg_advisory_lock`).
- `src/auth.rs` — `HMAC-SHA256` secret derivation (`derive_auth_token`), random user secret generation (`generate_random_user_secret`), HS256 JWT signing/parsing/verification, constant-time comparison (`subtle::ConstantTimeEq`), cookie extraction, and `Set-Cookie` builder.
- `src/oidc.rs` — Generic OIDC client (`OidcService`) with cached discovery/JWKS (24h TTL + retry on verification failure), PKCE + nonce validation, stateless HMAC-signed `golinks_oidc_state` cookie, username claim extraction (ID token + `userinfo` fallback), and `sanitize_next_path`.
- `assets/favicon.ico` & `assets/favicon.png` — Bundled magnifier icons (`.ico` and 512×512 `.png`) embedded into the binary via `include_bytes!`.
- `frontend/` — React 18 + `react-router-dom` (`HashRouter`) + Vite + `vite-plugin-singlefile` app that builds to a single self-contained `frontend/dist/index.html`. Includes `version.js` (`resolveAppVersion` / `APP_VERSION` from `VITE_APP_VERSION`, falling back to `'local build'`) and `components/AppFooter.jsx` rendered on authenticated views only.
- `Dockerfile` — Multi-stage build (`node:24-slim` → `rust:1-trixie` → `debian:trixie-slim`) accepting optional `ARG APP_VERSION` (`ENV VITE_APP_VERSION=$APP_VERSION`), copying `build.rs`, `db/`, and `frontend/dist/index.html` to `/app/public/index.html`, defaulting to `GOLINKS_DB_ENGINE=sqlite` and `GOLINKS_DB_PATH=/data/golinks.db`.
- `Dockerfile.release` — Multi-arch release image packaging prebuilt `bin/golinks-${TARGETARCH}` + `public/`, defaulting to `GOLINKS_DB_ENGINE=sqlite` and `GOLINKS_DB_PATH=/data/golinks.db`.
- `.github/workflows/linux.yml`, `windows.yml` & `macos.yml` — Independent CI/CD workflows triggered on `push` to `main` (ignoring `README.md`, `AGENTS.md`, `MEMORY.md`, `docs/**/*.md`, `.gitignore`), `release` (`published`), and `workflow_dispatch`. `linux.yml` sets `APP_VERSION` (stripped release tag on `release`, 7-char `HEAD` SHA otherwise), runs frontend tests/build with `VITE_APP_VERSION="${APP_VERSION}"`, static Linux `musl` binary builds via `cross` (`x86_64-unknown-linux-musl` with `cargo test`, `aarch64-unknown-linux-musl`), release asset uploads, Docker `amd64`/`arm64` smoke tests, and multi-arch `ghcr.io` pushes without waiting on Windows/macOS; `windows.yml` (`windows-latest` / `windows-11-arm`) and `macos.yml` (`macos-latest`) build and upload platform binaries independently.

## Critical Architectural Invariants

Do **not** break these invariants without explicit user approval:

1. **Minimal 1-Char Root Prefix Namespace:**
   - Only `GET /` (single-file React UI + OIDC callback `?code=...&state=...` / `?error=...`), `GET /favicon.ico`, and `GET /favicon.png` live on root paths; all other endpoints use 1-char root prefixes to keep the root namespace clean for future public/short links:
     - `/a/*` — JSON API endpoints (`GET /a/getLinks`, `GET /a/getConfig`, `POST /a/login`, `POST /a/saveLink`, `POST /a/deleteLink`, `POST /a/saveConfig`).
     - `/g` — Go-link search & redirect (`GET /g?q={searchTerms}`).
     - `/o` — OpenSearch description XML (`GET /o[?s=<access_secret>]`).
     - `/s` — OpenSearch suggestions JSON (`GET /s?q={searchTerms}[&s=<access_secret>]`).
   - The React UI is served **only** at `GET /` as a single-file HTML bundle (`vite-plugin-singlefile`) so no `/assets/*` or `/bundle.js` paths are needed.
   - Client-side routing **must** use `HashRouter` (`/#/`, `/#/edit`, `/#/edit/:keyword`, `/#/settings`).
   - Unmatched paths hit an auth-aware fallback: authenticated requests return `404 Not Found` (with refreshed sliding-window cookie), unauthenticated requests in OIDC mode redirect (`302 Found`) to the OIDC provider, and unauthenticated requests in single-user mode return `401 Unauthorized`.
2. **Authentication & Security:**
   - Never put login/session secrets (`GOLINKS_USER_SECRET_KEY`, `user_secret`, or `golinks_auth` JWTs) in URLs. Both single-user and OIDC modes use an `HttpOnly; SameSite=Lax; Path=/` cookie named `golinks_auth` (plus `; Secure` unless `GOLINKS_SECURE_COOKIE=false`) holding a compact HS256 JWT (`sub`, `iat`, `exp`) signed with `users.user_secret`, with a sliding-window expiry controlled by `GOLINKS_SESSION_TTL_DAYS` (default `30` days) refreshed on every valid request.
   - For cookie-less OpenSearch suggestion clients (e.g., Firefox), each user has a separate, narrowly-scoped random `users.access_secret` (64-char hex, lazily generated on first access) propagated via `?s=...` from authenticated `GET /` → `GET /o?s=...` → `GET /s?q=...&s=...`. `s` is strictly limited to OpenSearch suggestions (never grants login, redirect, link CRUD, config access, or session cookie refresh) and is verified in constant time.
   - Single-user mode (`GOLINKS_OIDC_ENABLED=false`, default) stores `HMAC-SHA256(key, "golinks-session-v1")` (`auth::derive_auth_token`) in `users.user_secret`—never the raw `GOLINKS_USER_SECRET_KEY`.
   - OIDC mode (`GOLINKS_OIDC_ENABLED=true`) ignores `GOLINKS_USERNAME` and `GOLINKS_USER_SECRET_KEY`, redirects unauthenticated `/`, `/g`, and unmatched requests directly to the OIDC provider using a stateless HMAC-signed `golinks_oidc_state` cookie, and auto-provisions users via `Database::get_or_create_user` with a random 64-char hex `user_secret` (preserving existing non-empty secrets and rotating empty secrets).
   - Always use constant-time comparison (`auth::constant_time_eq` / `verify_jwt_signature`, rejecting empty secrets) for derived secrets, JWT signatures, and OIDC state verification.
   - Keep `Referrer-Policy: no-referrer` and `X-Content-Type-Options: nosniff` on **every** response, and `Cache-Control: no-store` on every response except the public embedded `/favicon.ico` and `/favicon.png` routes (which return `Cache-Control: public, max-age=86400`).
   - Sanitize `next` redirect targets (must start with `/`, not `//`, no `\`, `\r`, `\n`).
3. **Database & Migrations:**
   - When `GOLINKS_OIDC_ENABLED=false`, `GOLINKS_USER_SECRET_KEY` is required (non-empty) and `GOLINKS_USERNAME` defaults to `golinks` (max 255 chars); startup syncs the active user via `Database::sync_user` and stores `AuthMode::SingleUser { active_user_id }` in `AppState`.
   - When `GOLINKS_OIDC_ENABLED=true`, `GOLINKS_OIDC_ISSUER_URL`, `GOLINKS_OIDC_CLIENT_ID`, `GOLINKS_OIDC_CLIENT_SECRET`, and `GOLINKS_OIDC_REDIRECT_URI` are required (`GOLINKS_OIDC_SCOPES` defaults to `openid profile email`, `GOLINKS_OIDC_USERNAME_CLAIM` defaults to `preferred_username`); startup warms OIDC discovery lazily and stores `AuthMode::Oidc(Arc<OidcService>)` in `AppState`.
   - `GOLINKS_DB_ENGINE` selects `sqlite` (default; uses `GOLINKS_DB_PATH`, defaulting to `./golinks.db` locally and `/data/golinks.db` in Docker) or `postgresql` (requires `GOLINKS_DB_HOST`, `GOLINKS_DB_NAME`, `GOLINKS_DB_USERNAME`, `GOLINKS_DB_PASSWORD`; `GOLINKS_DB_PORT` defaults to `5432`).
   - Keep all database DDL and incremental migrations in `db/sqlite/` and `db/postgres/` (`full_schema.sql` plus matching `migration_vXXXXXXX.sql` files across both engines); `build.rs` embeds them at compile time and fails the build on version mismatch.
   - PostgreSQL objects reside in the `golinks` schema (connections set `search_path=golinks`), while SQLite uses the default `main` schema.
   - All link, tag, bigram, and config queries and mutations (`list_links`, `get_link_target`, `find_similar_link_candidates`, `save_link`, `delete_link`, `get_user_config`, `save_user_config`) must remain scoped by `user_id` to preserve multi-user data isolation; unused tags are automatically pruned for `user_id` and `link_grams` are synced inside `save_link` transactions (`ON DELETE CASCADE` cleans up grams and user config on delete).
4. **Privacy (Public Repo):**
   - Never commit personal domains, personal self-hosted service names, or real secrets in code, tests, docs, or commit messages. Always use generic placeholders (`example.com`, `docs`, `notes`, `google`, `someSuperSecretValue`, etc.).
5. **Licensing (`AGPL-3.0-or-later`):**
   - The project is licensed under the GNU Affero General Public License v3.0 or later (`AGPL-3.0-or-later`). Keep the verbatim license text in root `LICENSE`, `license = "AGPL-3.0-or-later"` in `Cargo.toml`, `"license": "AGPL-3.0-or-later"` in `frontend/package.json`, and `LABEL org.opencontainers.image.licenses="AGPL-3.0-or-later"` + `COPY LICENSE /app/LICENSE` in `Dockerfile` and `Dockerfile.release`.
   - Every new source file (`build.rs`, `src/**/*.rs`, `frontend/src/**/*.{js,jsx,css}`) **must** start with an SPDX license header: `// SPDX-License-Identifier: AGPL-3.0-or-later` for `.rs`/`.js`/`.jsx` files and `/* SPDX-License-Identifier: AGPL-3.0-or-later */` for `.css` files.
   - Only introduce third-party dependencies with licenses compatible with `AGPL-3.0-or-later`.

## Build, Test & Local Development

- **Backend tests:** `cargo test` (optionally set `GOLINKS_TEST_PG_HOST` to run `optional_postgres_end_to_end`).
- **Build frontend single-file bundle:** `npm --prefix frontend run build` (outputs `frontend/dist/index.html`, which `cargo run` loads automatically).
- **Frontend dev server (with API proxy to `:8080`):** `npm --prefix frontend run dev`
- **Run locally (PowerShell):**
  ```powershell
  $env:GOLINKS_USER_SECRET_KEY = "someSuperSecretValue"
  $env:GOLINKS_DB_PATH = "$env:TEMP\golinks.db"
  $env:GOLINKS_SECURE_COOKIE = "false"
  cargo run
  ```
- **Verification before committing:** Run both `cargo build` and `cargo test` for any Rust changes (ensure **zero compiler warnings** in both non-test and test builds) and `npm --prefix frontend run build` for any `frontend/` changes.

## Keeping Documentation Updated

Whenever you add features, change API contracts, add/rename environment variables, alter routing/auth behavior, or update build/release workflows, **update both `AGENTS.md` and `MEMORY.md`** (and `README.md` for user-facing changes) in the same task so future sessions stay accurate.
