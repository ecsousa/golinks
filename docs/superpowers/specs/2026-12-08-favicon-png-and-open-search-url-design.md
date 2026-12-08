# Embedded PNG Favicon & `action=search` Open Button Design

## Intent & Why

Brave on Android did not display an icon for Golinks (using `favicon.ico`) and required a search matching the `/?action=search&q=...` OpenSearch template to register reliably. Extracting a crisp 64×64 PNG (`assets/favicon.png`) alongside the existing `assets/favicon.ico`, serving both embedded icons without authentication (dropping the unused `FAVICON_FILE` override), pointing the OpenSearch XML `<Image>` at `/favicon.png`, and switching the main page's **Open ↗** button to `/?action=search&q=...` simplifies favicon handling and aligns UI link opening with the OpenSearch search template.

## Goals

- Extract the embedded 64×64 RGBA PNG from `assets/favicon.ico` into `assets/favicon.png` (keeping `assets/favicon.ico`).
- Serve both `GET /favicon.ico` (`image/x-icon`) and `GET /favicon.png` (`image/png`) directly from embedded binary bytes without authentication (with standard security headers).
- Remove `FAVICON_FILE` env var override (`FaviconData`, `load_favicon_from_env`, `favicon_content_type`, `AppState.favicon`).
- Update `GET /?action=opensearch` XML to emit `<Image width="64" height="64" type="image/png">{origin}/favicon.png</Image>`.
- Update `LinkList.jsx` **Open ↗** (direct link and `%s` parameter modal) to open `/?action=search&q=<encoded query>`, and inject `<link rel="icon" type="image/png" href="/favicon.png">` in `frontend/vite.config.js`.

## Non-Goals & Anti-Goals

- **Non-goal:** Custom runtime favicon overrides (`FAVICON_FILE` is explicitly removed).
- **Anti-goal:** Requiring authentication for `/favicon.ico` or `/favicon.png`, or removing `/favicon.ico`.

## Constraints

- **Reserved non-root paths:** Only `/favicon.ico` and `/favicon.png` are reserved non-root paths.
- **Security headers & privacy:** Both favicon routes inherit `Referrer-Policy: no-referrer`, `Cache-Control: no-store`, `X-Content-Type-Options: nosniff`; keep generic placeholders in code/tests/docs.
- **Zero warnings:** `npm --prefix frontend run build`, `cargo build`, and `cargo test` must pass with zero warnings.

## Approaches Considered

1. **Dual embedded icons (`favicon.ico` + `favicon.png`) with `FAVICON_FILE` removed (Picked):**
   - Zero runtime file I/O or config surface; guarantees valid `image/png` (64×64) for OpenSearch and `image/x-icon` for legacy `/favicon.ico` requests.
2. **Keeping `FAVICON_FILE` override alongside two embedded formats (Rejected):**
   - Adds complexity (single override file vs. two format-specific routes) for a feature the user explicitly chose to drop.

## Decided Behavior

1. **Assets & Backend (`assets/favicon.png`, `src/opensearch.rs`, `src/main.rs`):**
   - `assets/favicon.png` contains the lossless 64×64 RGBA PNG extracted from `assets/favicon.ico`.
   - `DEFAULT_FAVICON_ICO_BYTES` and `DEFAULT_FAVICON_PNG_BYTES` are embedded via `include_bytes!`.
   - `GET /favicon.ico` returns `200 OK`, `Content-Type: image/x-icon`; `GET /favicon.png` returns `200 OK`, `Content-Type: image/png`; neither requires authentication.
   - `opensearch::render_opensearch_xml(origin: &str, access_secret: Option<&str>) -> String` emits `<Image width="64" height="64" type="image/png">{escaped_origin}/favicon.png</Image>`.
2. **Frontend (`frontend/src/components/LinkList.jsx`, `frontend/vite.config.js`):**
   - **Open ↗** `href` uses `/?action=search&q=${encodeURIComponent(key)}`.
   - `%s` modal submit opens `/?action=search&q=${encodeURIComponent(paramValue ? `${promptLink.key} ${paramValue}` : promptLink.key)}`.
   - `frontend/vite.config.js` injects `<link rel="icon" type="image/png" href="/favicon.png">` in `<head>`.
3. **Docs:** Update `AGENTS.md`, `MEMORY.md`, and `README.md` to remove `FAVICON_FILE`, document `/favicon.ico` + `/favicon.png`, and note **Open ↗** uses `/?action=search&q=...`.
