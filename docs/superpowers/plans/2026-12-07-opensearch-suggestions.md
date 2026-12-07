# OpenSearch Suggestions & Static-Link Fallback Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add browser-agnostic OpenSearch discovery, a per-user Fallback Suggestions URL with hybrid go-link + upstream autocomplete, and fallback-URL routing when extra parameters are passed to a `%s`-less go-link.

**Architecture:** Isolate origin inference, OpenSearch XML rendering, upstream OpenSearch JSON fetching (`reqwest` with 1.5s timeout), and Option 1 blending in a new `src/opensearch.rs` module. Expose discovery and suggestions on `/` via `?action=opensearch` and `?action=opensearchSuggest` to preserve the zero-path-collision invariant, persist `fallback_suggestions_url` in `user_config` via migration `v0000006` (SQLite + PostgreSQL), and update `handle_redirect`, `Settings.jsx`, and `frontend/index.html`.

**Tech Stack:** Rust (Axum 0.8, Tokio, SQLx 0.8 SQLite/PostgreSQL, Reqwest 0.12 rustls-tls), React 18 + Vite (`vite-plugin-singlefile`).

**Spec:** `docs/superpowers/specs/2026-12-07-opensearch-suggestions-design.md`

## Global Constraints

- **No path collisions:** All new endpoints live on `/` via `?action=opensearch` and `?action=opensearchSuggest` (no new top-level routes).
- **Dual-database parity:** `db/sqlite/migration_v0000006.sql` and `db/postgres/migration_v0000006.sql` (plus both `full_schema.sql` files) must have matching version numbers; PostgreSQL objects live in the `golinks` schema.
- **Multi-user isolation:** `fallback_suggestions_url` and keyword suggestions remain strictly scoped by `user_id`.
- **Security headers & privacy:** All responses keep `Referrer-Policy: no-referrer`, `Cache-Control: no-store`, `X-Content-Type-Options: nosniff`; use generic placeholders (`example.com`, `docs`, `google`, etc.) in code, tests, and docs.
- **Zero warnings:** `cargo build` and `cargo test` must pass with zero compiler warnings; `npm --prefix frontend run build` must succeed.

## Review Focus

- **Proxy header chains & hostile `Host` headers:** `X-Forwarded-Host: go.example.com, internal:8080` must use only the first host; `Host` values with XML/control/whitespace characters must be rejected cleanly without XML injection. (Pinned in Task 2.)
- **Upstream timeout / non-2xx / malformed JSON:** A hanging (>1.5s) or failing upstream suggestion server must degrade gracefully to go-link suggestions only and still return `200 OK` OpenSearch JSON. (Pinned in Task 2 & Task 3.)
- **Unauthenticated omnibox requests:** `GET /?action=opensearch` must return `200 OK` XML without auth; `GET /?action=opensearchSuggest&q=doc` must return `200 OK` `["doc", []]` without 401 or OIDC 302 redirects. (Pinned in Task 3.)
- **Trailing space on a `%s`-less go-link:** `/docs%20` (whitespace-only parameter after decoding) should still redirect to the `docs` link rather than falling back to search, whereas `/docs%20extra` should route to `fallback_search_url`. (Pinned in Task 3.)
- **Case-insensitive deduplication in blended suggestions:** If a go-link `Docs` and an upstream suggestion `docs` both match, only `Docs` appears once at the top. (Pinned in Task 2.)

---

### Task 1: Database Migration `v0000006` & `UserConfig` Persistence

**Files:**
- Create: `db/sqlite/migration_v0000006.sql`
- Create: `db/postgres/migration_v0000006.sql`
- Modify: `db/sqlite/full_schema.sql:51-55`
- Modify: `db/postgres/full_schema.sql:53-57`
- Modify: `src/db/mod.rs:73-78,851-916` (and DB tests in `src/db/mod.rs`)

**Interfaces:**
- Produces:
  - `pub struct UserConfig { pub fallback_search_url: Option<String>, pub fallback_suggestions_url: Option<String> }`
  - `Database::get_user_config(&self, user_id: i32) -> Result<UserConfig, DbError>`
  - `Database::save_user_config(&self, user_id: i32, fallback_search_url: Option<&str>, fallback_suggestions_url: Option<&str>) -> Result<UserConfig, DbError>`

- [ ] **Step 1: Add failing DB unit test in `src/db/mod.rs`**

Add a test `user_config_persists_fallback_suggestions_url_and_isolates_users` that:
- Calls `get_user_config(u1)` and asserts both `fallback_search_url` and `fallback_suggestions_url` are `None`.
- Calls `save_user_config(u1, Some("https://search.example.com/?q=%s"), Some("https://suggest.example.com/?q=%s"))` and asserts both fields round-trip via `get_user_config(u1)`.
- Asserts `get_user_config(u2)` still returns `UserConfig::default()`.
- Clears `fallback_suggestions_url` (`None`) while keeping `fallback_search_url` and asserts only `fallback_suggestions_url` becomes `None`.

Also update existing `save_user_config` calls in `src/db/mod.rs` and `src/main.rs` tests to pass the new third argument (`None`) once the signature changes, or verify failure first.

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test user_config_persists_fallback_suggestions_url_and_isolates_users`
Expected: FAIL (missing `fallback_suggestions_url` field / argument mismatch).

- [ ] **Step 3: Create migration `v0000006` and update schemas + `src/db/mod.rs`**

- `db/sqlite/migration_v0000006.sql`: `ALTER TABLE user_config ADD COLUMN fallback_suggestions_url VARCHAR(512);`
- `db/postgres/migration_v0000006.sql`: `ALTER TABLE golinks.user_config ADD COLUMN IF NOT EXISTS fallback_suggestions_url VARCHAR(512);`
- Add `fallback_suggestions_url VARCHAR(512),` to `user_config` in both `db/sqlite/full_schema.sql` and `db/postgres/full_schema.sql`.
- Update `UserConfig`, `get_user_config`, and `save_user_config` in `src/db/mod.rs` (both SQLite and PostgreSQL arms), plus any existing callers in `src/main.rs` (passing `None` temporarily until Task 3 wires it).

- [ ] **Step 4: Run DB tests (including migration upgrade test) to verify pass**

Run: `cargo test db::`
Expected: PASS with zero warnings.

- [ ] **Step 5: Commit**

```bash
git add db/sqlite/ db/postgres/ src/db/mod.rs src/main.rs
git commit -m "feat(db): add fallback_suggestions_url to user_config (migration v0000006)"
```

---

### Task 2: `GOLINKS_PUBLIC_URL` Config, Autocomplete Keyword Ranking & `src/opensearch.rs`

**Files:**
- Modify: `src/db/config.rs:76-200` (and unit tests in `src/db/config.rs`)
- Modify: `src/similarity.rs:73-135` (and unit tests in `src/similarity.rs`)
- Create: `src/opensearch.rs`
- Modify: `src/main.rs:1-5` (register `mod opensearch;`)

**Interfaces:**
- Produces:
  - `AppConfig.public_url: Option<String>` (parsed from `GOLINKS_PUBLIC_URL`: optional; if non-empty must be valid `http://` or `https://` URL with host, trailing `/` stripped).
  - `similarity::rank_autocomplete_keywords(query: &str, candidates: Vec<(String, String)>, limit: usize) -> Vec<String>` (exact case-insensitive match first, then prefix matches, then substring/fuzzy matches above threshold, capped at `limit`).
  - `opensearch::DEFAULT_UPSTREAM_TIMEOUT: Duration` (`Duration::from_millis(1500)`).
  - `opensearch::build_http_client() -> reqwest::Client` (configured with `DEFAULT_UPSTREAM_TIMEOUT` and `redirect::Policy::none()`).
  - `opensearch::resolve_public_origin(configured_public_url: Option<&str>, headers: &HeaderMap, secure_cookie: bool) -> String`
  - `opensearch::render_opensearch_xml(origin: &str, favicon_content_type: &str) -> String`
  - `opensearch::parse_upstream_suggestions(body: &[u8]) -> Vec<String>`
  - `opensearch::fetch_upstream_suggestions(client: &reqwest::Client, template: &str, query: &str) -> Vec<String>`
  - `opensearch::blend_suggestions(golink_keywords: Vec<String>, upstream: Vec<String>, max_total: usize) -> Vec<String>`

- [ ] **Step 1: Write failing unit tests across `config.rs`, `similarity.rs`, and `opensearch.rs`**

- In `src/db/config.rs`: test `GOLINKS_PUBLIC_URL` unset (`None`), valid (`https://go.example.com/` → `Some("https://go.example.com")`), and invalid (`ftp://bad` or `not-a-url` → `Err`).
- In `src/similarity.rs`: test `rank_autocomplete_keywords` returns exact match first (`"docs"` before `"docs/api"` before fuzzy `"dcos"`), caps at `limit`, and filters unrelated entries.
- In `src/opensearch.rs`:
  - `resolve_public_origin_prefers_env_then_forwarded_headers_then_host_and_rejects_malformed`: covers `GOLINKS_PUBLIC_URL` override, `X-Forwarded-Proto` + comma-separated `X-Forwarded-Host: go.example.com, internal:8080`, `Host` fallback, `secure_cookie` default scheme, and hostile `Host: evil.com"><script>` falling back safely to `http://localhost` / `https://localhost`.
  - `render_opensearch_xml_includes_urls_and_escapes_special_chars`: verifies `<ShortName>Golinks</ShortName>`, `{origin}/{searchTerms}`, `{origin}/?action=opensearchSuggest&amp;q={searchTerms}`, and `{origin}/favicon.ico`.
  - `parse_upstream_suggestions_handles_google_format_and_malformed_json`: verifies `["rust", ["rust lang", "rustup"], [], {}]` → `["rust lang", "rustup"]`, and invalid JSON / wrong shape → `[]`.
  - `blend_suggestions_puts_golinks_first_dedups_case_insensitively_and_caps`: verifies `["Docs", "docs/api"]` + `["docs", "docker", "dogs"]` with cap 4 → `["Docs", "docs/api", "docker", "dogs"]`.
  - `fetch_upstream_suggestions_handles_ok_error_and_timeout`: spawns a local `tokio::net::TcpListener` Axum mock server with `/ok`, `/err` (500), and `/slow` (sleeps longer than a short test client timeout) and asserts `/ok` returns parsed suggestions while `/err` and `/slow` return `[]`.

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test opensearch::`
Expected: FAIL (module/functions not yet implemented).

- [ ] **Step 3: Implement `GOLINKS_PUBLIC_URL` parsing, `rank_autocomplete_keywords`, and `src/opensearch.rs`**

- `src/db/config.rs`: add `pub public_url: Option<String>` to `AppConfig`; parse `GOLINKS_PUBLIC_URL` via optional URL validation (`http`/`https`, `has_host`, strip trailing `/`).
- `src/similarity.rs`: implement `rank_autocomplete_keywords` (exact case-insensitive match gets top tier `2.0`, prefix `cand.starts_with(&q)` gets `1.0 + ratio`, otherwise reuse existing `partial_score.max(edit_sim)` >= `MIN_SIMILARITY_SCORE`).
- `src/opensearch.rs`: implement the 6 functions above. For `resolve_public_origin`, accept host values matching `[A-Za-z0-9.\-:\[\]]+` (covers domains, IPv4, IPv6 `[::1]`, and optional `:port`) after splitting `X-Forwarded-Host` on `,` and trimming; accept `X-Forwarded-Proto` only if `http` or `https` (first comma-separated value).

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test config:: similarity:: opensearch::`
Expected: PASS with zero warnings.

- [ ] **Step 5: Commit**

```bash
git add src/db/config.rs src/similarity.rs src/opensearch.rs src/main.rs
git commit -m "feat(opensearch): add origin inference, XML rendering, upstream fetcher, and blending"
```

---

### Task 3: Wire OpenSearch Endpoints, `getConfig`/`saveConfig`, and Static-Link Parameter Fallback in `src/main.rs`

**Files:**
- Modify: `src/main.rs:107-165,427-456,477-580,699-872,1040-1093` (and integration tests in `src/main.rs`)

**Interfaces:**
- Consumes:
  - `UserConfig`, `Database::get_user_config`, `Database::save_user_config` (Task 1)
  - `AppConfig.public_url`, `similarity::rank_autocomplete_keywords`, `opensearch::*` (Task 2)
- Produces:
  - `GET /?action=opensearch` → `200 OK`, `application/opensearchdescription+xml; charset=utf-8`
  - `GET /?action=opensearchSuggest&q=<query>` → `200 OK`, `application/x-suggestions+json; charset=utf-8`, body `[query, [suggestions...]]`
  - `GET /?action=getConfig` / `POST /?action=saveConfig` JSON field `fallbackSuggestionsUrl`
  - Updated `handle_redirect` routing `%s`-less matched links with non-whitespace parameters to `fallback_search_url` when set

- [ ] **Step 1: Add failing integration tests in `src/main.rs`**

Add integration tests covering:
1. `opensearch_xml_infers_proxy_origin_and_respects_public_url_override`: unauthenticated `GET /?action=opensearch` with `X-Forwarded-Proto: https` + `X-Forwarded-Host: go.example.com` returns `200 OK`, `application/opensearchdescription+xml`, and URLs under `https://go.example.com`; when `state.public_url` is `Some("https://override.example.com")`, uses the override instead.
2. `opensearch_suggest_returns_empty_when_unauthenticated_and_golinks_only_without_fallback`: unauthenticated `GET /?action=opensearchSuggest&q=doc` returns `200 OK`, `application/x-suggestions+json`, `["doc", []]`; authenticated returns `["doc", ["docs"]]` (and refreshes `Set-Cookie`).
3. `opensearch_suggest_blends_single_token_and_uses_upstream_only_for_multi_token`: spawns a local mock suggestion server, saves `fallbackSuggestionsUrl` via `POST /?action=saveConfig`, verifies:
   - Single-token `q=doc` returns `["doc", ["docs", ...upstream...]]` with go-links first and deduplicated.
   - Multi-token `q=docs%20tutorial` skips go-link matching and returns upstream suggestions only.
   - When upstream returns 500, single-token `q=doc` still returns `200 OK` with `["doc", ["docs"]]`.
4. `config_api_validates_and_persists_fallback_suggestions_url`: `saveConfig` rejects URL missing `%s` or non-http scheme with `400`, accepts valid URL, returns both `fallbackSearchUrl` and `fallbackSuggestionsUrl` from `getConfig` and `saveConfig`.
5. `redirect_routes_static_link_with_parameters_to_fallback_when_configured`:
   - `docs` → `https://docs.example.com` (no `%s`), `fallback_search_url = https://search.example.com/?q=%s`:
     - `GET /docs%20how%20to` → `302` to `https://search.example.com/?q=docs+how+to`.
     - `GET /docs` → `302` to `https://docs.example.com`.
     - `GET /docs%20` (trailing space only) → `302` to `https://docs.example.com`.
     - `GET /google%20rust` (has `%s`) → `302` to `https://www.google.com/search?q=rust`.
   - With `fallback_search_url = None`:
     - `GET /docs%20how%20to` → `302` to `https://docs.example.com` (preserves existing behavior).

- [ ] **Step 2: Run new tests to verify they fail**

Run: `cargo test opensearch_ redirect_routes_static_link_with_parameters`
Expected: FAIL.

- [ ] **Step 3: Implement wiring in `src/main.rs`**

- Add `pub public_url: Option<String>` and `pub http_client: reqwest::Client` to `AppState` (initialized in `main()` and `test_state()`).
- Add `q: Option<String>` to `RootQuery` and `#[serde(default)] fallback_suggestions_url: String` to `SaveConfigRequest`.
- Generalize `validate_fallback_search_url` into `validate_template_url(raw: &str, field_name: &str) -> Result<Option<String>, String>` and use it for both `fallback_search_url` and `fallback_suggestions_url`.
- Update `getConfig` and `saveConfig` JSON responses to include `"fallbackSuggestionsUrl"`.
- Add `Some("opensearch")` arm in `handle_root_get` calling `opensearch::resolve_public_origin` and `opensearch::render_opensearch_xml` with `Content-Type: application/opensearchdescription+xml; charset=utf-8`.
- Add `Some("opensearchSuggest")` arm in `handle_root_get`:
  - `q = query.q.as_deref().unwrap_or("")`.
  - If unauthenticated or `q.trim().is_empty()`, return `200 OK` `application/x-suggestions+json; charset=utf-8` with `json!([q, []])` (with refreshed cookie if authenticated).
  - Load `user_config` (on DB error, gracefully fall back to `UserConfig::default()`).
  - If `!q.trim().chars().any(char::is_whitespace)`: run `state.db.find_similar_link_candidates(user.user_id, q.trim(), SUGGEST_CANDIDATE_LIMIT)` and optional `opensearch::fetch_upstream_suggestions(&state.http_client, url, q.trim())` concurrently via `tokio::join!`; rank go-links with `similarity::rank_autocomplete_keywords(q.trim(), candidates, 5)`; blend with `opensearch::blend_suggestions(golinks, upstream, 10)`.
  - Else (multi-token): skip DB lookup; fetch upstream suggestions if configured (capped at 10).
  - Return `200 OK` `application/x-suggestions+json; charset=utf-8` with `json!([q, suggestions])` + refreshed cookie.
- Update `handle_redirect`:
  - Extract a helper `build_fallback_redirect_target(fallback_template: &str, trimmed: &str, query: Option<&str>) -> String` shared between the not-found branch and the `%s`-less-with-parameters branch.
  - When `Some(template)` has `!template.contains("%s")`: decode `rest_raw` and check `!decoded_rest.trim().is_empty()`. If non-empty, load `user_config.fallback_search_url`; if `Some(fallback_template)`, redirect to `build_fallback_redirect_target(...)` and log `RedirectKind::Fallback` when verbose. Otherwise redirect to `template`.

- [ ] **Step 4: Run full Rust test suite & build**

Run: `cargo build && cargo test`
Expected: PASS with zero compiler warnings.

- [ ] **Step 5: Commit**

```bash
git add src/main.rs
git commit -m "feat(api): add OpenSearch discovery/suggestions and static-link parameter fallback"
```

---

### Task 4: Frontend OpenSearch Discovery, Settings UI & Documentation

**Files:**
- Modify: `frontend/index.html:1-12`
- Modify: `frontend/src/api.js:109-146`
- Modify: `frontend/src/components/Settings.jsx:1-194`
- Modify: `AGENTS.md`
- Modify: `MEMORY.md`
- Modify: `README.md`

**Interfaces:**
- Consumes:
  - `GET /?action=opensearch`
  - `GET /?action=getConfig` → `{ fallbackSearchUrl, fallbackSuggestionsUrl }`
  - `POST /?action=saveConfig` ← `{ fallbackSearchUrl, fallbackSuggestionsUrl }`

- [ ] **Step 1: Add OpenSearch `<link>` tag and wire `fallbackSuggestionsUrl` in frontend**

- `frontend/index.html`: add `<link rel="search" type="application/opensearchdescription+xml" title="Golinks" href="/?action=opensearch" />` inside `<head>`.
- `frontend/src/api.js`: return `fallbackSuggestionsUrl: data.fallbackSuggestionsUrl || ''` from `getConfig()` and accept/send `fallbackSuggestionsUrl` in `saveConfig({ fallbackSearchUrl, fallbackSuggestionsUrl })`.
- `frontend/src/components/Settings.jsx`:
  - Generalize `validateFallbackSearchUrl` into `validateTemplateUrl(raw, label)`.
  - Add `fallbackSuggestionsUrl` state, load from `getConfig()`, validate both fields on submit, send both to `saveConfig()`.
  - Add the **Fallback Suggestions URL** form field below **Fallback Search URL** with placeholder `https://suggestqueries.google.com/complete/search?client=firefox&q=%s` and hint text explaining OpenSearch JSON suggestions and that leaving it empty serves only go-link keywords.

- [ ] **Step 2: Build frontend and run frontend tests (if any) + Rust verification**

Run: `npm --prefix frontend run build && cargo build && cargo test`
Expected: Vite builds `frontend/dist/index.html` cleanly; `cargo build` and `cargo test` pass with zero warnings.

- [ ] **Step 3: Update `AGENTS.md`, `MEMORY.md`, and `README.md`**

- Document `src/opensearch.rs`, `migration_v0000006.sql` (`user_config.fallback_suggestions_url`), `GOLINKS_PUBLIC_URL`, `/?action=opensearch`, `/?action=opensearchSuggest`, `<link rel="search" ...>` in `frontend/index.html`, and the static-link-with-parameters fallback behavior.
- In `README.md`, add `GOLINKS_PUBLIC_URL` to the environment variables table and add a short note under **Browser Setup** explaining OpenSearch auto-discovery and **Fallback Suggestions URL**.

- [ ] **Step 4: Commit**

```bash
git add frontend/index.html frontend/src/api.js frontend/src/components/Settings.jsx AGENTS.md MEMORY.md README.md
git commit -m "feat(ui,docs): add OpenSearch discovery link, Fallback Suggestions URL setting, and docs"
```
