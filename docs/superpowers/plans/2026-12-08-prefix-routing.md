# Prefix-Based Routing Migration Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Replace `/?action=...` query dispatch and root `/<keyword>` fallback redirects with explicit 1-char-prefixed routes (`/a/*`, `/g`, `/o`, `/s`) and an auth-aware fallback handler.

**Architecture:** `src/main.rs` mounts `/`, `/favicon.ico`, `/favicon.png`, `/g`, `/o`, `/s` directly on the Axum `Router`, nests the 7 JSON API handlers under `/a`, and uses `.fallback(handle_fallback)` for unmatched paths. `src/opensearch.rs` and `frontend/` update their discovery, XML template, API, link-opening, and dev-proxy URLs to match.

**Tech Stack:** Rust (Axum, Tokio, `serde`), React 18 + Vite (`vite-plugin-singlefile`), Node `node:test`.

**Spec:** [2026-12-08-prefix-routing-design.md](file:///Users/esousa/workspace/golinks/docs/superpowers/specs/2026-12-08-prefix-routing-design.md)

## Global Constraints

- Only `GET /` (UI HTML + OIDC callback), `GET /favicon.ico`, and `GET /favicon.png` are preserved root routes.
- All responses must keep `Referrer-Policy: no-referrer`, `X-Content-Type-Options: nosniff`, and `Cache-Control: no-store` (except `/favicon.ico` and `/favicon.png` which keep `public, max-age=86400`).
- Sliding-window `golinks_auth` cookie refresh applies to all authenticated responses (including authenticated `404` fallback responses).
- `access_secret` (`s` query param) is strictly scoped to `/o` and `/s` and never accepted on `/a/*`, `/g`, or fallback.
- Zero compiler warnings in both `cargo build` and `cargo test`.
- No personal domains or real secrets anywhere in code, tests, or docs.

## Review Focus

1. Unmatched paths (`/docs`, `/a/unknown`, `POST /unknown`) return `404` + refreshed cookie when authenticated, `401` when unauthenticated in single-user mode, and `302` to OIDC login (preserving `next`) when unauthenticated in OIDC mode — pinned in Task 2.
2. Legacy `/?action=...` requests do not dispatch API/search actions, and `POST /` returns `405 Method Not Allowed` with security headers — pinned in Task 2.
3. Wrong HTTP verbs on known routes (`GET /a/login`, `POST /a/getLinks`, `POST /g`) return `405 Method Not Allowed` — pinned in Task 2.
4. OpenSearch discovery `<link>` on `/o` uses `?s=<secret>` (not `&amp;s=<secret>`), while `/s?q={searchTerms}&amp;s=<secret>` in OpenSearch XML keeps `&amp;s=` — pinned in Task 1.
5. Clicking a "Did you mean?" suggestion in `EditLink.jsx` (with or without a pending parameter) navigates to `/g?q=...` instead of `/<keyword>` — pinned in Task 3.

---

### Task 1: Update OpenSearch XML & HTML Discovery URLs

**Files:**
- Modify: `src/opensearch.rs:79-119`, `src/opensearch.rs:237-278`

**Interfaces:**
- Consumes: none
- Produces:
  - `opensearch::render_opensearch_xml(origin: &str, access_secret: Option<&str>) -> String` emitting `{origin}/g?q={searchTerms}` and `{origin}/s?q={searchTerms}[&amp;s=<secret>]`
  - `opensearch::inject_opensearch_discovery_url(html: &str, origin: &str, access_secret: Option<&str>) -> String` rewriting `href="/o"` to `href="{origin}/o[?s=<secret>]"`

- [ ] **Step 1: Update OpenSearch unit tests to expect `/g`, `/s`, and `/o[?s=...]`**

In `src/opensearch.rs`, update `render_opensearch_xml_includes_urls_and_escapes_special_chars` and `inject_opensearch_discovery_url_rewrites_with_full_origin_and_optional_secret`:
- Assert `template="https://go.example.com/g?q={searchTerms}"`
- Assert `template="https://go.example.com/s?q={searchTerms}"` and `template="https://go.example.com/s?q={searchTerms}&amp;s=deadbeef1234"`
- Assert `inject_opensearch_discovery_url` rewrites `href="/o"` to `href="https://go.example.com/o"` (unauthed) and `href="https://go.example.com/o?s=abc123def456"` (authed), and does not contain `&amp;s=` or `href="/o"`.

- [ ] **Step 2: Run OpenSearch unit tests to verify they fail**

Run: `cargo test opensearch::tests`
Expected: FAIL on `render_opensearch_xml_includes_urls_and_escapes_special_chars` and `inject_opensearch_discovery_url_rewrites_with_full_origin_and_optional_secret`.

- [ ] **Step 3: Update `render_opensearch_xml` and `inject_opensearch_discovery_url` in `src/opensearch.rs`**

- In `render_opensearch_xml`: change search template to `{escaped_origin}/g?q={{searchTerms}}` and suggestions template to `{escaped_origin}/s?q={{searchTerms}}{secret_suffix}`.
- In `inject_opensearch_discovery_url`: change `secret_suffix` to `format!("?s={}", xml_escape(secret))` and replace `href="/o"` with `href="{escaped_origin}/o{secret_suffix}"`.

- [ ] **Step 4: Run OpenSearch unit tests to verify they pass**

Run: `cargo test opensearch::tests`
Expected: PASS (all `opensearch::tests` pass, zero warnings).

- [ ] **Step 5: Commit**

```bash
git add src/opensearch.rs
git commit -m "refactor(opensearch): use /g, /s, and /o routes"
```

---

### Task 2: Migrate Backend Axum Router, Handlers & Fallback

**Files:**
- Modify: `src/main.rs`

**Interfaces:**
- Consumes: `opensearch::render_opensearch_xml`, `opensearch::inject_opensearch_discovery_url` (from Task 1)
- Produces: HTTP routes on `build_router(state: AppState) -> Router`:
  - `GET /`, `GET /favicon.ico`, `GET /favicon.png`
  - `GET /g?q=<query>`
  - `GET /o[?s=<secret>]`
  - `GET /s?q=<query>[&s=<secret>]`
  - `GET /a/getLinks`, `GET /a/suggestLinks?keyword=<kw>`, `GET /a/getConfig`
  - `POST /a/login`, `POST /a/saveLink`, `POST /a/deleteLink`, `POST /a/saveConfig`
  - Fallback (any unmatched path/method): authenticated → `404` + refreshed cookie; unauthenticated + OIDC → `302` to OIDC login (preserving `next`); unauthenticated + single-user → `401`.

- [ ] **Step 1: Update `FALLBACK_UI_HTML`, query structs, handlers, and `build_router` in `src/main.rs`**

- Change `FALLBACK_UI_HTML` discovery link to `href="/o"`.
- Replace `RootQuery` + `ActionQuery` with typed structs:
  - `RootQuery { code, state, error, error_description, next }`
  - `SearchQuery { q: Option<String> }`
  - `SuggestLinksQuery { keyword: Option<String> }`
  - `OpenSearchQuery { s: Option<String> }`
  - `OpenSearchSuggestQuery { q: Option<String>, s: Option<String> }`
- Split `handle_root_get` / `handle_root_post` into dedicated handlers:
  - `handle_root_get` (`GET /` — UI HTML + OIDC callback only)
  - `handle_search` (`GET /g`)
  - `handle_opensearch` (`GET /o`)
  - `handle_opensearch_suggest` (`GET /s`)
  - `handle_get_links` (`GET /a/getLinks`), `handle_suggest_links` (`GET /a/suggestLinks`), `handle_get_config` (`GET /a/getConfig`)
  - `handle_login` (`POST /a/login`), `handle_save_link` (`POST /a/saveLink`), `handle_delete_link` (`POST /a/deleteLink`), `handle_save_config` (`POST /a/saveConfig`)
- Add `handle_fallback(State(state): State<AppState>, headers: HeaderMap, uri: Uri) -> Response`:
  - `authenticate_session` returns `Ok(Some((_user, refreshed_cookie)))` → `with_set_cookie(json_error(StatusCode::NOT_FOUND, "Not found"), refreshed_cookie)`
  - `Ok(None)` + `AuthMode::Oidc(oidc)` → `redirect_to_oidc_login(&state, oidc, &sanitize_next_path(uri.path_and_query().map(|pq| pq.as_str()))).await`
  - `Ok(None)` + `AuthMode::SingleUser { .. }` → `unauthorized_json(&state)`
  - `Err(resp)` → `resp`
- Remove unused `handle_redirect` and `split_link_and_rest`.
- Update `build_router`:
  ```rust
  let api_router = Router::new()
      .route("/getLinks", get(handle_get_links))
      .route("/suggestLinks", get(handle_suggest_links))
      .route("/getConfig", get(handle_get_config))
      .route("/login", post(handle_login))
      .route("/saveLink", post(handle_save_link))
      .route("/deleteLink", post(handle_delete_link))
      .route("/saveConfig", post(handle_save_config));

  Router::new()
      .route("/", get(handle_root_get))
      .route("/favicon.ico", get(handle_favicon_ico))
      .route("/favicon.png", get(handle_favicon_png))
      .route("/g", get(handle_search))
      .route("/o", get(handle_opensearch))
      .route("/s", get(handle_opensearch_suggest))
      .nest("/a", api_router)
      .fallback(handle_fallback)
      .layer(middleware::from_fn(add_security_headers))
      .with_state(state)
  ```

- [ ] **Step 2: Update existing integration tests in `src/main.rs` and add fallback/method/legacy-route tests**

- Migrate all existing test URIs in `src/main.rs` from `/?action=...` to `/a/*`, `/g?q=...`, `/o`, `/s`, and from `/<keyword>` redirect tests to `/g?q=...`. Remove `split_link_and_rest_splits_on_spaces_only`.
- Add integration test `fallback_returns_404_when_authed_401_single_user_and_oidc_redirect`:
  - Single-user unauthenticated `GET /docs`, `GET /a/unknown`, `POST /unknown` → `401` + security headers.
  - Single-user authenticated `GET /docs`, `GET /a/unknown` → `404` + refreshed `Set-Cookie` + security headers.
  - OIDC unauthenticated `GET /docs` → `302` to OIDC authorize URL with `golinks_oidc_state` cookie; after callback lands on `/docs` with session cookie → `404`.
- Add integration test `legacy_action_query_and_wrong_methods_are_rejected`:
  - `GET /?action=getLinks` returns `200 text/html` (UI, not JSON).
  - `POST /`, `GET /a/login`, `POST /a/getLinks`, `POST /g` return `405 Method Not Allowed` with security headers.

- [ ] **Step 3: Build and run all Rust tests**

Run: `cargo build && cargo test`
Expected: PASS with zero warnings in both `cargo build` and `cargo test`.

- [ ] **Step 4: Commit**

```bash
git add src/main.rs
git commit -m "refactor(router): migrate to /a/*, /g, /o, /s routes and auth-aware fallback"
```

---

### Task 3: Update Frontend API, Navigation, Dev Proxy & Tests

**Files:**
- Modify: `frontend/src/api.js`
- Modify: `frontend/src/openUrl.js`
- Modify: `frontend/src/openUrl.test.js`
- Modify: `frontend/src/components/EditLink.jsx:1-5`, `frontend/src/components/EditLink.jsx:191-197`
- Modify: `frontend/vite.config.js`

**Interfaces:**
- Consumes: Backend routes from Task 2 (`/a/*`, `/g`, `/o`, `/s`)
- Produces:
  - `buildOpenSearchUrl(key, paramValue = '')` returning `/g?q=${encodeURIComponent(query)}`
  - Built single-file bundle `frontend/dist/index.html` with `<link rel="search" ... href="/o">`

- [ ] **Step 1: Update `frontend/src/openUrl.test.js` to expect `/g?q=...`**

Update all assertions in `frontend/src/openUrl.test.js` from `/?action=search&q=...` to `/g?q=...`.

- [ ] **Step 2: Run frontend unit tests to verify failure**

Run: `node --test frontend/src/*.test.js`
Expected: FAIL in `frontend/src/openUrl.test.js`.

- [ ] **Step 3: Update `openUrl.js`, `api.js`, `EditLink.jsx`, and `vite.config.js`**

- `frontend/src/openUrl.js`: return `` `/g?q=${encodeURIComponent(query)}` ``.
- `frontend/src/api.js`:
  - `getLinks` → `/a/getLinks`
  - `suggestLinks` → `` `/a/suggestLinks?keyword=${encodeURIComponent(keyword)}` ``
  - `login` → `/a/login`
  - `saveLink` → `/a/saveLink`
  - `deleteLink` → `/a/deleteLink`
  - `getConfig` → `/a/getConfig`
  - `saveConfig` → `/a/saveConfig`
- `frontend/src/components/EditLink.jsx`:
  - Import `buildOpenSearchUrl` from `../openUrl.js`.
  - Update `handleSuggestionClick(suggestedKey)` to decode `pendingRestRaw` via `safeDecodeQuery(pendingRestRaw)` and call `window.location.assign(buildOpenSearchUrl(suggestedKey, pendingRestRaw ? safeDecodeQuery(pendingRestRaw) : ''))`.
- `frontend/vite.config.js`:
  - Change OpenSearch `<link>` `href` from `'/?action=opensearch'` to `'/o'`.
  - Replace the `/` proxy with explicit proxies for `'/a'`, `'/g'`, `'/o'`, `'/s'`, `'/favicon.ico'`, and `'/favicon.png'` targeting `http://localhost:8080` (`changeOrigin: true`).

- [ ] **Step 4: Run frontend unit tests and production build**

Run: `node --test frontend/src/*.test.js && npm --prefix frontend run build`
Expected: All tests PASS and `frontend/dist/index.html` builds cleanly containing `href="/o"`.

- [ ] **Step 5: Commit**

```bash
git add frontend/src/api.js frontend/src/openUrl.js frontend/src/openUrl.test.js frontend/src/components/EditLink.jsx frontend/vite.config.js
git commit -m "refactor(frontend): migrate API, links, suggestions, and proxy to prefix routes"
```

---

### Task 4: Update Documentation & Final Verification

**Files:**
- Modify: `AGENTS.md`
- Modify: `MEMORY.md`
- Modify: `README.md`

**Interfaces:**
- Consumes: Final route contracts from Tasks 1–3
- Produces: Accurate project documentation matching the implemented routes

- [ ] **Step 1: Update `AGENTS.md`, `MEMORY.md`, and `README.md`**

- `AGENTS.md`: Update Repository Layout and Critical Architectural Invariants (replace `/?action=...` and `/<keyword>` invariant with the 1-char prefix route structure `/a/*`, `/g`, `/o`, `/s`, preserved `/`, `/favicon.ico`, `/favicon.png`, and auth-aware fallback).
- `MEMORY.md`: Update HTTP endpoints, OpenSearch discovery/XML URLs, fallback behavior, and Vite proxy notes.
- `README.md`: Update feature summary, `GOLINKS_PUBLIC_URL` description, OIDC section, browser search engine URL (`https://go.example.com/g?q=%s`), and dev proxy note.

- [ ] **Step 2: Run full verification suite**

Run: `cargo build && cargo test && node --test frontend/src/*.test.js && npm --prefix frontend run build`
Expected: All builds and tests PASS with zero warnings.

- [ ] **Step 3: Commit**

```bash
git add AGENTS.md MEMORY.md README.md
git commit -m "docs: update routing documentation for /a/*, /g, /o, /s"
```
