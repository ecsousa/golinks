# OpenSearch Suggestions & Static-Link Fallback Design

## Intent & Why

When `golinks` is configured as a browser's default search engine with a Fallback Search URL (e.g., `https://www.google.com/search?q=%s`), unmatched queries fall through to Google, but browser address-bar autocomplete suggestions are lost. Adding browser-agnostic OpenSearch discovery and a hybrid suggestions endpoint restores search suggestions in Brave, Chrome, Firefox, and other browsers while also surfacing matching go-link keywords as you type. Additionally, routing `%s`-less go-links with extra parameters to the Fallback Search URL prevents accidental parameter loss when a search happens to start with a static link's keyword.

## Goals

- Browser-agnostic OpenSearch auto-discovery from `/` (`<link rel="search" ...>` + `GET /?action=opensearch`), inferring the public origin behind a reverse proxy with an optional `GOLINKS_PUBLIC_URL` override.
- Per-user **Fallback Suggestions URL** setting (`user_config.fallback_suggestions_url`) configurable in Settings alongside Fallback Search URL.
- Hybrid OpenSearch suggestions endpoint (`GET /?action=opensearchSuggest&q=...`) returning:
  - Only matching go-link keywords when no Fallback Suggestions URL is configured.
  - Blended go-link keywords + proxied upstream suggestions when configured.
- In `handle_redirect`, if a keyword matches a link whose target does **not** contain `%s` and the user provided extra parameters (`!rest_raw.is_empty()`), redirect to `fallback_search_url` (when configured) with the full query instead of ignoring the parameters.

## Non-Goals & Anti-Goals

- **Non-goal:** Multi-token go-link matching (e.g., suggesting `<keyword> <arg>` after a space).
- **Non-goal:** Caching upstream search suggestions across requests or exposing suggestions to unauthenticated callers.
- **Anti-goal:** Introducing new top-level paths that could collide with go-link keywords.
- **Anti-goal:** Stalling browser typing if an upstream suggestion provider is slow or unreachable, or triggering OIDC redirects/401 popups from background omnibox requests.

## Constraints

- **No path collisions:** All new endpoints live on `/` via `?action=opensearch` and `?action=opensearchSuggest`.
- **Dual-database parity:** Migration `v0000006` and `full_schema.sql` must stay in sync across `db/sqlite/` and `db/postgres/` (`golinks` schema).
- **Multi-user isolation:** `fallback_suggestions_url` and keyword suggestions are strictly scoped to `user_id`.
- **Security headers & privacy:** Keep `Referrer-Policy: no-referrer`, `Cache-Control: no-store`, `X-Content-Type-Options: nosniff`; XML-escape inferred origins and reject malformed `Host`/`X-Forwarded-Host` values; use generic placeholders in code, tests, and docs.

## Approaches Considered

1. **Dedicated `src/opensearch.rs` module + parallel DB/upstream fan-out (Picked):**
   - Keeps `src/main.rs` lean by isolating origin inference, XML rendering, upstream HTTP fetching (`reqwest` with short timeout), and suggestion blending in `src/opensearch.rs` (matching `auth.rs`, `oidc.rs`, `similarity.rs`).
   - Runs DB lookup and upstream fetch concurrently via `tokio::join!` for low omnibox latency.
2. **Direct upstream URL in OpenSearch XML (Rejected):**
   - Zero proxy overhead, but cannot blend the user's own go-link keywords.
3. **Inlining all logic into `src/main.rs` (Rejected):**
   - `src/main.rs` is already ~3,150 lines; a separate module is cleaner to read and unit-test.

## Decided Behavior

### 1. OpenSearch Discovery (`GET /?action=opensearch`)
- `frontend/index.html` adds `<link rel="search" type="application/opensearchdescription+xml" title="Golinks" href="/?action=opensearch" />`.
- `GET /?action=opensearch` is accessible without authentication and returns `Content-Type: application/opensearchdescription+xml; charset=utf-8` with:
  - `<ShortName>Golinks</ShortName>`
  - `<Url type="text/html" template="{origin}/{searchTerms}"/>`
  - `<Url type="application/x-suggestions+json" template="{origin}/?action=opensearchSuggest&amp;q={searchTerms}"/>`
  - `<Image width="16" height="16" type="{favicon_content_type}">{origin}/favicon.ico</Image>`
- **Origin resolution:**
  1. `GOLINKS_PUBLIC_URL` env var if set (validated `http://` or `https://` URL with host, trailing `/` stripped).
  2. Otherwise inferred from `X-Forwarded-Proto` (fallback: `https` when `GOLINKS_SECURE_COOKIE=true`, else `http`) and first value of `X-Forwarded-Host` (fallback: `Host`, then `localhost`), validated to reject invalid/injectable characters.

### 2. Per-User Fallback Suggestions URL
- Migration `v0000006` adds `fallback_suggestions_url VARCHAR(512)` to `user_config` (SQLite & PostgreSQL).
- Validation matches `fallback_search_url`: optional (empty clears), max 512 chars, ASCII graphic chars only, valid `http://` or `https://` with host, must contain `%s`.
- `GET /?action=getConfig` and `POST /?action=saveConfig` include `fallbackSuggestionsUrl` (`#[serde(default)]` on request for backwards compatibility).
- `Settings.jsx` adds a **Fallback Suggestions URL** field below **Fallback Search URL** (placeholder: `https://suggestqueries.google.com/complete/search?client=firefox&q=%s`).

### 3. Hybrid Suggestions (`GET /?action=opensearchSuggest&q=...`)
- Returns `200 OK` with `Content-Type: application/x-suggestions+json; charset=utf-8` and body `[query, [suggestions...]]`.
- If unauthenticated, returns `[query, []]` silently (no 401/redirect). If authenticated, refreshes the sliding-window session cookie.
- **Blending (Option 1):**
  - Empty/whitespace `q` → `[q, []]`.
  - **Single-token `q`** (no whitespace): match go-link keywords (exact/prefix matches prioritized before fuzzy matches, up to 5) and, if `fallback_suggestions_url` is set, fetch upstream suggestions in parallel. Place go-link matches first, then append case-insensitively deduplicated upstream suggestions (capped at 10 total).
  - **Multi-token `q`** (contains whitespace): skip go-link matching; return upstream suggestions only (or `[]` if no `fallback_suggestions_url` is set).
- **Upstream resilience:** Shared `reqwest::Client` with 1.5s timeout; parses OpenSearch JSON `[string, [string, ...]]`. Any timeout, network error, non-2xx status, or invalid JSON degrades gracefully to go-link suggestions only.

### 4. Static-Link + Parameters Fallback (`handle_redirect`)
- When `get_link_target` finds `Some(template)` and `!template.contains("%s")` and `!rest_raw.is_empty()`:
  - Check `user_config.fallback_search_url`.
  - If configured, redirect to `fallback_search_url` with `%s` replaced by the full query (matching the not-found fallback path and logging `RedirectKind::Fallback` in `-v` mode).
  - If not configured, preserve existing behavior (redirect to `template`).

## Calls Left to the Builder / Proposed Defaults

- **Caps & timeout:** Up to 5 go-link suggestions, 10 total blended suggestions, 1.5s upstream fetch timeout.
- **Keyword matching query:** Reuse `find_similar_link_candidates` (or add a prefix-prioritized DB query) and rank exact → prefix → fuzzy matches.
- **Docs:** Update `AGENTS.md`, `MEMORY.md`, and `README.md` with `GOLINKS_PUBLIC_URL`, OpenSearch discovery/suggestions endpoints, `fallback_suggestions_url`, and the static-link parameter fallback behavior.
