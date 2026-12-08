# Embedded PNG Favicon & `action=search` Open Button Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add embedded `assets/favicon.png` (64×64) served unauthenticated at `/favicon.png` alongside `/favicon.ico` (dropping `FAVICON_FILE`), point OpenSearch XML `<Image>` at `/favicon.png`, and update the UI **Open ↗** button to use `/?action=search&q=...`.

**Architecture:** Extract the embedded 64×64 PNG from `assets/favicon.ico` into `assets/favicon.png`. Remove `FaviconData` / `FAVICON_FILE` from `src/main.rs` and serve both `/favicon.ico` and `/favicon.png` directly from `include_bytes!`. Simplify `opensearch::render_opensearch_xml` to always emit the 64×64 PNG `<Image>`. Update `LinkList.jsx` (with a small tested URL builder helper) and `frontend/vite.config.js`.

**Tech Stack:** Rust (Axum 0.8), React 18 + Vite (`vite-plugin-singlefile`).

**Spec:** `docs/superpowers/specs/2026-12-08-favicon-png-and-open-search-url-design.md`

## Global Constraints

- **Reserved non-root paths:** Only `/favicon.ico` and `/favicon.png` are reserved non-root paths; both must work without authentication and include standard security headers.
- **No `FAVICON_FILE`:** Remove `FAVICON_FILE` env var handling and `AppState.favicon`.
- **Zero warnings:** `npm --prefix frontend run build`, `node --test`, `cargo build`, and `cargo test` must pass with zero warnings.

## Review Focus

- **Unauthenticated access to `/favicon.ico` and `/favicon.png` in BOTH SingleUser and OIDC modes:** Neither route may redirect to login/OIDC or return 401. (Pinned in Task 1.)
- **Valid PNG magic bytes (`\x89PNG\r\n\x1a\n`) and `Content-Type: image/png` on `/favicon.png`:** Ensures browsers/Brave actually decode the image. (Pinned in Task 1.)
- **Special characters in keywords and `%s` parameters on **Open ↗** (`docs/api`, `a&b`, `foo bar`):** `buildOpenSearchUrl` must properly `encodeURIComponent` so `&`, `?`, `#`, `+`, and spaces round-trip cleanly through `/?action=search&q=...`. (Pinned in Task 2.)
- **OpenSearch XML `<Image>` dimensions and MIME:** Must emit `width="64" height="64" type="image/png"` pointing to `{origin}/favicon.png`. (Pinned in Task 1.)

---

### Task 1: Extract `assets/favicon.png`, Serve `/favicon.ico` & `/favicon.png`, Drop `FAVICON_FILE`, and Update OpenSearch XML

**Files:**
- Create: `assets/favicon.png`
- Modify: `src/opensearch.rs:79-107,236-265`
- Modify: `src/main.rs` (favicon handlers, router, `AppState`, `main()`, tests)

**Interfaces:**
- Produces:
  - `GET /favicon.ico` → `200 OK`, `image/x-icon` (unauthenticated)
  - `GET /favicon.png` → `200 OK`, `image/png` (unauthenticated)
  - `opensearch::render_opensearch_xml(origin: &str, access_secret: Option<&str>) -> String`

- [ ] **Step 1: Extract 64×64 PNG from `assets/favicon.ico` to `assets/favicon.png` and update failing tests**

- Extract icon index 3 (64×64 PNG) from `assets/favicon.ico` into `assets/favicon.png` and verify with `file assets/favicon.png` (`PNG image data, 64 x 64, 8-bit/color RGBA`).
- Update `render_opensearch_xml_includes_urls_and_escapes_special_chars` in `src/opensearch.rs` to call `render_opensearch_xml(origin, access_secret)` (2 args) and assert `<Image width="64" height="64" type="image/png">https://go.example.com/favicon.png</Image>`.
- Replace `favicon_endpoint_serves_default_and_override` in `src/main.rs` with `favicon_endpoints_serve_embedded_ico_and_png_without_auth` testing both SingleUser and OIDC routers:
  - `GET /favicon.ico` → `200 OK`, `image/x-icon`, security headers, exact `DEFAULT_FAVICON_ICO_BYTES`.
  - `GET /favicon.png` → `200 OK`, `image/png`, security headers, starts with `\x89PNG\r\n\x1a\n` and equals `DEFAULT_FAVICON_PNG_BYTES`.

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test -- favicon opensearch::`
Expected: FAIL (signature mismatch / `/favicon.png` route missing).

- [ ] **Step 3: Implement embedded PNG/ICO handlers, drop `FAVICON_FILE`, and simplify `render_opensearch_xml`**

- `src/opensearch.rs`: change `render_opensearch_xml(origin: &str, access_secret: Option<&str>) -> String` to emit `<Image width="64" height="64" type="image/png">{escaped_origin}/favicon.png</Image>`.
- `src/main.rs`:
  - Embed `DEFAULT_FAVICON_ICO_BYTES` (`../assets/favicon.ico`) and `DEFAULT_FAVICON_PNG_BYTES` (`../assets/favicon.png`).
  - Remove `FaviconData`, `favicon_content_type`, `default_favicon`, `load_favicon_from_env`, and `AppState.favicon`.
  - Add `handle_favicon_ico` and `handle_favicon_png`, register `.route("/favicon.ico", get(handle_favicon_ico))` and `.route("/favicon.png", get(handle_favicon_png))` in `build_router`.
  - Update `Some("opensearch")` call to `opensearch::render_opensearch_xml(&origin, access_secret.as_deref())`.

- [ ] **Step 4: Run full Rust build & tests**

Run: `cargo build && cargo test`
Expected: PASS with zero compiler warnings.

- [ ] **Step 5: Commit**

```bash
git add assets/favicon.png src/opensearch.rs src/main.rs
git commit -m "feat(favicon): serve embedded favicon.png and favicon.ico without auth and drop FAVICON_FILE"
```

---

### Task 2: Update Frontend **Open ↗** Button, `<link rel="icon">`, and Docs

**Files:**
- Create: `frontend/src/openUrl.js`
- Create: `frontend/src/openUrl.test.js`
- Modify: `frontend/src/components/LinkList.jsx`
- Modify: `frontend/vite.config.js`
- Modify: `AGENTS.md`, `MEMORY.md`, `README.md`

**Interfaces:**
- Produces:
  - `buildOpenSearchUrl(key, paramValue = '') -> string` returning `/?action=search&q=<encoded>`
  - `<link rel="icon" type="image/png" href="/favicon.png">` in built `frontend/dist/index.html`

- [ ] **Step 1: Write failing unit test in `frontend/src/openUrl.test.js`**

Test `buildOpenSearchUrl`:
- `buildOpenSearchUrl('docs')` → `'/?action=search&q=docs'`
- `buildOpenSearchUrl('docs/api')` → `'/?action=search&q=docs%2Fapi'`
- `buildOpenSearchUrl('google', 'rust & axum')` → `'/?action=search&q=google%20rust%20%26%20axum'`
- `buildOpenSearchUrl('docs', '')` → `'/?action=search&q=docs'`

- [ ] **Step 2: Run test to verify it fails**

Run: `node --test frontend/src/openUrl.test.js`
Expected: FAIL (`openUrl.js` not found).

- [ ] **Step 3: Implement `openUrl.js`, update `LinkList.jsx` & `vite.config.js`, and update docs**

- Create `frontend/src/openUrl.js` implementing `buildOpenSearchUrl(key, paramValue = '')`.
- Update `frontend/src/components/LinkList.jsx` to use `buildOpenSearchUrl` in both the **Open ↗** `href` and `handlePromptSubmit` (and remove unused `encodeLinkPath`).
- Update `frontend/vite.config.js` post-plugin to also inject `<link rel="icon" type="image/png" href="/favicon.png">`.
- Update `AGENTS.md`, `MEMORY.md`, and `README.md` (remove `FAVICON_FILE`, document `/favicon.ico` + `/favicon.png`, OpenSearch XML PNG image, and **Open ↗** using `/?action=search&q=...`).

- [ ] **Step 4: Run frontend tests, frontend build, and full Rust verification**

Run: `node --test frontend/src/*.test.js && npm --prefix frontend run build && cargo build && cargo test`
Expected: PASS with zero warnings, and `frontend/dist/index.html` contains `<link rel="icon" type="image/png" href="/favicon.png">`.

- [ ] **Step 5: Commit**

```bash
git add frontend/src/openUrl.js frontend/src/openUrl.test.js frontend/src/components/LinkList.jsx frontend/vite.config.js AGENTS.md MEMORY.md README.md
git commit -m "feat(ui,docs): open links via action=search, add PNG favicon link, and update docs"
```
