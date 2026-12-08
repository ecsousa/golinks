# MEMORY.md

Living project memory, design decisions, and current state for `golinks`.

> **Maintenance Note:** Update this file (and `AGENTS.md`) whenever requirements, API contracts, environment variables, UI flows, or architectural decisions change.

---

## Current Behavior & Flows

### 1. Routing & Redirect Semantics
- **`GET /` (no `action` query param):**
  - **Single-user mode (`GOLINKS_OIDC_ENABLED=false`):** Serves the single-file React UI (`index.html`), rewriting `href="/?action=opensearch"` to the full resolved public origin (`href="{origin}/?action=opensearch"` when unauthenticated, or `href="{origin}/?action=opensearch&amp;s=<access_secret>"` when a valid `golinks_auth` JWT cookie is present, ensuring `users.access_secret` exists and refreshing the sliding-window cookie).
  - **OIDC mode (`GOLINKS_OIDC_ENABLED=true`):**
    - If `code` or `error` query param is present, handles the OIDC callback (verifies `golinks_oidc_state` cookie, exchanges code + PKCE, verifies ID token & nonce, extracts `GOLINKS_OIDC_USERNAME_CLAIM` from ID token or `userinfo` fallback, provisions/loads user via `Database::get_or_create_user`, sets `golinks_auth` JWT cookie, clears `golinks_oidc_state`, and redirects to sanitized `next`). OIDC errors return `400`/`401`/`403`/`502` without redirecting in a loop.
    - Otherwise, if authenticated via `golinks_auth` JWT, ensures `users.access_secret` exists, rewrites the OpenSearch discovery `<link>` href to `{origin}/?action=opensearch&amp;s=<access_secret>`, and serves the UI HTML with a refreshed `Set-Cookie`; if unauthenticated, redirects (`302 Found`) directly to the OIDC provider with a signed `golinks_oidc_state` cookie.
- **`GET /favicon.ico` & `GET /favicon.png`:** Serve the bundled `assets/favicon.ico` (`image/x-icon`) and `assets/favicon.png` (`image/png`, 512×512) directly from embedded binary bytes without requiring authentication, with `Cache-Control: public, max-age=86400` (all other responses retain `Cache-Control: no-store`).
- **Unauthenticated `GET /<anything>`:**
  - Single-user mode: redirects (`302 Found`) to `/?next=<url-encoded path_and_query>`.
  - OIDC mode: redirects (`302 Found`) directly to the OIDC provider with `next` preserved in `golinks_oidc_state`.
- **Authenticated `GET /<keyword>[ <param>]`:**
  - Validates the `golinks_auth` HS256 JWT cookie (`sub` -> DB user lookup -> constant-time HMAC-SHA256 verification against non-empty `user.user_secret`, plus `user_id == active_user_id` in single-user mode), looks up `link_target` in `links` scoped by `user.user_id`, and attaches a refreshed `Set-Cookie` (sliding window).
  - Splits on the earliest space separator (`%20` or literal space) only—`/` is allowed inside keywords (e.g., `key1/subitem something else` resolves keyword `key1/subitem` with substitution `something else`).
  - **Link found, no `%s`:** If non-whitespace space-separated parameters were provided and the user has a `fallback_search_url` configured, redirects (`302 Found`) to the fallback search URL with the full query; otherwise redirects directly to the target.
  - **Link found, contains `%s`:** Percent-decodes the remainder, encodes it with `form_urlencoded::byte_serialize` (spaces → `+`, `/` → `%2F`), and substitutes `%s` (or `""` if no remainder was given).
  - **Link not found:**
    - If the user has a `fallback_search_url` saved in `user_config`, reconstructs the full user input (request path without leading `/`, plus `?query` if present), percent-decodes it, encodes it with `form_urlencoded::byte_serialize`, substitutes `%s`, and redirects (`302 Found`) directly to the fallback search URL (without setting `golinks_pending_query`).
    - Otherwise, redirects (`302 Found`) to `/#/edit/<percent-encoded keyword>` so the user can immediately create it or pick a similar link, and sets a short-lived `golinks_pending_query` cookie (`SameSite=Lax; Path=/; Max-Age=60[; Secure]`, base64url JSON `{"key","rest"}` with `rest: ""` when no `%s` parameter was provided) so the browser URL stays clean at `/#/edit/<keyword>` and only actual miss redirects (not manual `/#/edit/<keyword>` visits) trigger "Did you mean?".

### 2. Backend API Contract (all on `/`)
- `GET /?action=getLinks` *(auth required)* → validates `golinks_auth` JWT, queries `links`, `link_tags`, and `tags` for `user.user_id`, returns `200 { "links": { "<key>": { "target": "...", "tags": [...] } }, "tags": [...] }` with refreshed `Set-Cookie` or `401 { "error": "Unauthorized", "oidcEnabled": <bool> }`.
- `GET /?action=suggestLinks&keyword=<kw>` *(auth required)* → validates `golinks_auth` JWT, queries `link_grams` via `idx_link_grams_user_gram(user_id, gram)` (with escaped `LIKE` fallback for 1-char / 0-overlap 2-char queries) for up to 25 candidates, ranks them in Rust (`src/similarity.rs`: Damerau-Levenshtein + prefix/substring scoring), and returns `200 { "suggestions": [ { "key": "...", "target": "..." }, ... ] }` (at most 3, excluding exact matches) with refreshed `Set-Cookie`.
- `POST /?action=login` → Single-user mode only (returns `403` when OIDC is enabled): JSON `{ "secret": "..." }` → derives `HMAC-SHA256(secret, "golinks-session-v1")`, constant-time checks against `user.user_secret` in DB; sets HS256 JWT `golinks_auth` cookie (`HttpOnly; SameSite=Lax; Path=/; Max-Age=<session_ttl_secs>[; Secure]`) and returns `200 { "ok": true }` or `401`.
- `POST /?action=saveLink` *(auth required)* → JSON `{ "originalKey"?: "...", "key": "...", "target": "...", "tags"?: [...] }` → validates keyword (1–32 chars, no whitespace/`?`/`#`, must not start with `/`; `/` allowed inside), target (1–512 chars, `http://` or `https://`), and tags (trimmed, lowercased, deduplicated, 1–32 chars, no whitespace), atomically creates/updates/renames in `links` and replaces `link_tags` while pruning unused `tags` for `user.user_id`, returns `200 { "links": { ... }, "tags": [...] }` with refreshed `Set-Cookie`.
- `POST /?action=deleteLink` *(auth required)* → JSON `{ "key": "..." }` → deletes link and prunes newly unused `tags` for `user.user_id`, returns `200 { "links": { ... }, "tags": [...] }` with refreshed `Set-Cookie` or `404`.
- `GET /?action=getConfig` *(auth required)* → loads `user_config` for `user.user_id`, returns `200 { "fallbackSearchUrl": "" | "https://...", "fallbackSuggestionsUrl": "" | "https://..." }` with refreshed `Set-Cookie`.
- `POST /?action=saveConfig` *(auth required)* → JSON `{ "fallbackSearchUrl": "...", "fallbackSuggestionsUrl"?: "..." }` → trims and validates both fields (empty clears to `NULL`; non-empty must be ≤ 512 chars, contain `%s`, and parse as a valid `http://` or `https://` URL with a host), upserts `user_config` for `user.user_id`, and returns `200 { "fallbackSearchUrl": "...", "fallbackSuggestionsUrl": "..." }` with refreshed `Set-Cookie` or `400`.
- `GET /?action=search&q=<query>` *(auth required; unauthenticated redirects to `/?next=...` or OIDC provider)* → query-parameter equivalent of `GET /<keyword>[ <param>]`, sharing the same `resolve_and_redirect` logic (empty/whitespace `q` redirects to `/`; non-empty `q` splits on the first space and resolves go-link targets, `%s` substitution, static-link parameter fallback, `fallback_search_url`, or `/#/edit/<keyword>` with `golinks_pending_query`).
- `GET /?action=opensearch[&s=<access_secret>]` *(no auth required)* → resolves public origin (`GOLINKS_PUBLIC_URL` → `X-Forwarded-Proto`/`X-Forwarded-Host` → `Host`) and returns `200 application/opensearchdescription+xml` pointing to `{origin}/?action=search&q={searchTerms}`, `{origin}/?action=opensearchSuggest&q={searchTerms}` (appending `&amp;s=<access_secret>` when `s` validates against a user or when authenticated via session cookie), `<Query role="example" searchTerms="docs" />`, and `{origin}/favicon.png` (512×512 `image/png`).
- `GET /?action=opensearchSuggest&q=<query>[&s=<access_secret>]` → returns `200 application/x-suggestions+json` (`[query, [suggestions...]]`). When `s` is present, authenticates exclusively via `users.access_secret` (enforcing `active_user_id` in single-user mode, no cookie fallback, no `Set-Cookie` refresh); when `s` is omitted, uses `golinks_auth` cookie auth with sliding-window refresh. Returns `[query, []]` silently when unauthenticated or empty. For authenticated single-token queries, runs DB candidate lookup (`rank_autocomplete_keywords`, cap 5) and optional upstream `fallback_suggestions_url` fetch (1.5s timeout) in parallel via `tokio::join!`, blending go-links first with case-insensitively deduplicated upstream suggestions (cap 10). Multi-token queries skip go-link matching and return upstream suggestions only.

### 3. React UI (`frontend/`)
- Built with **Vite + React 18 + `react-router-dom` (`HashRouter`) + `vite-plugin-singlefile`** (inlines JS & CSS into one `dist/index.html`, with a Vite `transformIndexHtml` post-plugin injecting `<link rel="search" type="application/opensearchdescription+xml" title="Golinks" href="/?action=opensearch">` so browsers auto-discover OpenSearch without Vite attempting to bundle `/` as a static asset).
- **401 handling:** When an API call returns `401` with `oidcEnabled: true`, the SPA navigates to `/` (`window.location.replace('/')`) to trigger the backend's direct OIDC redirect. When `oidcEnabled` is false, it renders `<LoginPage />` (supporting `?next=...`).
- **Links list (`LinkList.jsx`, `/#/`):** Sorted list, live search/filter box, clickable multi-select **OR** tag filter bar below the search box (combined with search via AND; deselecting all clears the tag filter; includes an `uncategorized` pseudo-tag pill shown only when both tagged and untagged links exist), tag badges on each link row, **New** button (`/#/edit`), click row to edit (`/#/edit/<keyword>`), and **Open ↗** action. Filter state (`query`, selected tags, and `uncategorized`) is lifted into `App.jsx` (and reconciled via `frontend/src/filterState.js` when link/tag data updates) so active search criteria survive navigating to/from `EditLink` (Save, Cancel, Delete, New, and browser Back) and reset on full page reload or session expiration.
  - If the link target contains `%s`, clicking **Open ↗** opens a modal dialog prompting for the parameter (**Go** / **Cancel**, `Escape` and backdrop dismiss) and opens `/?action=search&q=<encoded keyword + param>` in a new tab.
  - Otherwise **Open ↗** opens `/?action=search&q=<encoded keyword>` directly in a new tab.
- **Edit/Create view (`EditLink.jsx`, `/#/edit` and `/#/edit/:keyword`):** Keyword, Target, and whitespace-delimited Tags chip input (space, Tab, blur, Add button, or Save commits words into boxed chips; `×` or Backspace removes chips), **Save**, **Cancel**, and **Delete** (hidden when creating a new link or when `/#/edit/<keyword>` does not yet exist, with `<keyword>` pre-filled). When arriving from a missed golink redirect (`golinks_pending_query` cookie keyed to `<keyword>`, persisted into that history entry's `location.state.missContext` so browser Back preserves both "Did you mean?" and any `%s` parameter without cluttering the URL), calls `GET /?action=suggestLinks` and renders a **"Did you mean?"** card (up to 3 matches, hidden if none or on manual `/#/edit/<keyword>` visits) above the form; clicking a suggestion navigates to `/<suggested_key>` or `/<suggested_key>%20<rest_raw>` to preserve `%s` substitution.
- **Settings view (`Settings.jsx`, `/#/settings`):** Opened via a gear icon button next to **New** in the main header. Loads and saves per-user configuration (`fallbackSearchUrl`, `fallbackSuggestionsUrl`) via `getConfig`/`saveConfig` with client- and server-side validation.

### 4. Environment Variables
| Variable | Default | Purpose |
| --- | --- | --- |
| `GOLINKS_OIDC_ENABLED` | `false` | Enables multi-user OIDC mode (`true`/`false`); ignores `GOLINKS_USER_SECRET_KEY` and `GOLINKS_USERNAME`. |
| `GOLINKS_SESSION_TTL_DAYS` | `30` | Sliding-window JWT session lifetime in days (`1`–`3650`) for both single-user and OIDC modes. |
| `GOLINKS_USER_SECRET_KEY` | *(required when OIDC disabled)* | Raw secret key used to derive the single user's `HMAC-SHA256` token stored in `users.user_secret`. |
| `GOLINKS_USERNAME` | `golinks` | Active username in `users` when OIDC is disabled (max 255 chars). |
| `GOLINKS_OIDC_ISSUER_URL` | *(required when OIDC enabled)* | OIDC issuer URL for discovery. |
| `GOLINKS_OIDC_CLIENT_ID` | *(required when OIDC enabled)* | OIDC client ID. |
| `GOLINKS_OIDC_CLIENT_SECRET` | *(required when OIDC enabled)* | OIDC client secret (also derives HMAC key for `golinks_oidc_state`). |
| `GOLINKS_OIDC_REDIRECT_URI` | *(required when OIDC enabled)* | Registered callback URL pointing to `/` (e.g., `https://go.example.com/`). |
| `GOLINKS_OIDC_SCOPES` | `openid profile email` | Whitespace-separated OIDC scopes (`openid` always included). |
| `GOLINKS_OIDC_USERNAME_CLAIM` | `preferred_username` | Claim name in ID token / `userinfo` used as `users.user_name`. |
| `GOLINKS_DB_ENGINE` | `sqlite` | Database engine (`sqlite` or `postgresql`). |
| `GOLINKS_DB_PATH` | `./golinks.db` *(local)* / `/data/golinks.db` *(Docker)* | SQLite database file path (`sqlite` only; supports `:memory:` in tests). |
| `GOLINKS_DB_HOST` | *(required for `postgresql`)* | PostgreSQL hostname. |
| `GOLINKS_DB_PORT` | `5432` | PostgreSQL port. |
| `GOLINKS_DB_NAME` | *(required for `postgresql`)* | PostgreSQL database name. |
| `GOLINKS_DB_USERNAME` | *(required for `postgresql`)* | PostgreSQL username. |
| `GOLINKS_DB_PASSWORD` | *(required for `postgresql`; may be empty)* | PostgreSQL password. |
| `GOLINKS_ADDR` | `0.0.0.0:8080` | Bind address and port. |
| `GOLINKS_PUBLIC_URL` | *(inferred from proxy/Host headers)* | Optional public origin (`https://go.example.com`) used in `/?action=opensearch` templates. |
| `GOLINKS_SECURE_COOKIE` | `true` | Adds `Secure` cookie attribute (`false` for local HTTP). |
| `GOLINKS_UI_FILE` | `public/index.html` / `frontend/dist/index.html` | Optional explicit path to UI HTML bundle. |

---

## Key Decisions & Rationale

1. **Cookie Auth over URL-embedded Secret:** Chosen to prevent secrets/tokens from leaking via `Referer` headers, browser history/sync, and reverse-proxy access logs.
2. **Unified HS256 JWT Sessions with Per-User Secrets & Sliding Window:** Both OIDC and single-user modes issue compact HS256 JWTs (`sub`, `iat`, `exp`) signed with `users.user_secret` and extend the expiry by `GOLINKS_SESSION_TTL_DAYS` (default `30`) on every valid request. Clearing `user_secret` to `''` in DB immediately invalidates a user's sessions and triggers automatic regeneration on their next OIDC login.
3. **Root `/` as OIDC Callback URI + Stateless Signed State Cookie:** Avoids reserving any top-level path (no keyword collisions) and works with strict OIDC providers that forbid query params in `redirect_uri`. `golinks_oidc_state` is HMAC-signed with a key derived from `GOLINKS_OIDC_CLIENT_SECRET`, keeping the service stateless.
4. **Rustls-Only OIDC (`openidconnect` + `reqwest`):** Avoids OpenSSL so static Linux `musl` cross-builds (`x86_64`, `aarch64`) keep working cleanly. Discovery metadata/JWKS is cached (24h TTL, lazy retry if provider is still booting at startup, and one-shot refresh on ID token verification failure).
5. **Single-File Vite Bundle (`vite-plugin-singlefile`):** Avoids serving `/assets/*` or `/bundle.js` paths that would collide with link keywords or fail auth before login renders.
6. **SQLite & PostgreSQL via `sqlx` + Embedded Migrations (`v0000007`):** Schema `v0000002` widens `users.user_name` to `VARCHAR(255)` for OIDC username claims; `v0000003` adds per-user unique `tags` and many-to-many `link_tags` with `ON DELETE CASCADE` and auto-pruning of unused tags; `v0000004` adds `link_grams(user_id, link_id, gram)` indexed on `(user_id, gram)` with a `WITH RECURSIVE` backfill so `suggestLinks` filters candidates in the DB without scanning all links; `v0000005` adds `user_config(user_id PK/FK, fallback_search_url VARCHAR(512), updated_on)` for per-user settings; `v0000006` adds `user_config.fallback_suggestions_url VARCHAR(512)` for OpenSearch fallback suggestions; `v0000007` adds unique nullable `users.access_secret VARCHAR(64)` for narrowly-scoped cookie-less OpenSearch suggestions (Firefox). `build.rs` embeds `db/{sqlite,postgres}/full_schema.sql` and sorted `migration_vXXXXXXX.sql` files at compile time and enforces version parity across engines.
7. **Public Repo Privacy:** All personal domains/service names are scrubbed; keep all examples and tests generic (`example.com`, `auth.example.com`, `go.example.com`, `alice`, `bob`, `docs`, `notes`, `google`).
