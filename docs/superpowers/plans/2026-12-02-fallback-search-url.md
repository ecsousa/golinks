# Per-User Configuration Page & Fallback Search URL Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add a per-user Settings page (reached via a gear icon on the main page) with a persisted Fallback Search URL that catches unmatched go-link requests and redirects them with `%s` substituted by the full user input.

**Architecture:** Persist per-user configuration in a dedicated `user_config` table (migration `v0000005` for both SQLite and PostgreSQL), expose authenticated `GET /?action=getConfig` and `POST /?action=saveConfig` endpoints on `/`, check the user's `fallback_search_url` on link misses inside `handle_redirect`, and add a `/#/settings` view in the single-file React frontend.

**Tech Stack:** Rust (Axum 0.8, Tokio, SQLx 0.8 for SQLite/PostgreSQL, `url` 2, `form_urlencoded`, `percent-encoding`), React 18 + `react-router-dom` (`HashRouter`) + Vite (`vite-plugin-singlefile`).

**Spec:** [2026-12-02-fallback-search-url-design.md](file:///C:/workspace/golinks/docs/superpowers/specs/2026-12-02-fallback-search-url-design.md)

## Global Constraints

- No top-level path collisions: all API endpoints live on `/` via `?action=...`, and all frontend views use `HashRouter` (`/#/settings`).
- All database queries and mutations are scoped by `user_id` and preserve multi-user isolation.
- Matching DDL and migrations in `db/sqlite/` and `db/postgres/` (`full_schema.sql` + `migration_v0000005.sql`); PostgreSQL tables live in the `golinks` schema.
- Security headers (`Referrer-Policy: no-referrer`, `Cache-Control: no-store`, `X-Content-Type-Options: nosniff`) remain on every response; valid authenticated requests refresh the `golinks_auth` sliding-window cookie.
- Public repo privacy: use only generic placeholders (`example.com`, `search.example.com`, etc.) in code, tests, docs, and commits.
- Zero compiler warnings in `cargo build` and `cargo test`; frontend must build cleanly with `npm --prefix frontend run build`.
- Update `AGENTS.md`, `MEMORY.md`, and `README.md` in the same task.

## Review Focus

- **Query characters & special symbols in fallback input:** A user searching `c++ & rust?` or hitting `/what?a=1&b=2` must have the entire text (decoded path plus optional `?query`) form-URL-encoded when substituted into `%s`, so `&`, `+`, `?`, `#`, and spaces do not break the fallback search engine's query parameters.
- **Dangerous or malformed URL schemes:** Saving `javascript:alert(%s)`, `ftp://example.com/%s`, `https:///search?q=%s` (no host), or `not-a-url?q=%s` must be rejected with `400 Bad Request` on both client and server.
- **Matched links unaffected by fallback URL:** When a fallback search URL is configured, requests matching an existing go-link keyword (with or without `%s` arguments) must still redirect to the saved go-link target, never the fallback URL.
- **Clearing the fallback URL restores miss behavior:** Saving an empty (or whitespace-only) `fallbackSearchUrl` must clear the stored value (`NULL`) so subsequent misses once again redirect to `/#/edit/<encoded_key>` and set the `golinks_pending_query` cookie.
- **Multi-user config isolation:** One user's `fallback_search_url` must never affect another user's `getConfig` response or link-miss redirect behavior.

---

### Task 1: Database Schema (`v0000005`) & `user_config` Persistence

**Files:**
- Create: `db/sqlite/migration_v0000005.sql`
- Create: `db/postgres/migration_v0000005.sql`
- Modify: `db/sqlite/full_schema.sql`
- Modify: `db/postgres/full_schema.sql`
- Modify: `src/db/migrations.rs:400-440,450-523,590-639`
- Modify: `src/db/mod.rs`

**Interfaces:**
- Consumes: existing `Database`, `DbError`, `users` table (`user_id`).
- Produces in `src/db/mod.rs`:
  - `pub struct UserConfig { pub fallback_search_url: Option<String> }` (`#[derive(Debug, Clone, Default, PartialEq, Eq)]`)
  - `pub async fn Database::get_user_config(&self, user_id: i32) -> Result<UserConfig, DbError>`
  - `pub async fn Database::save_user_config(&self, user_id: i32, fallback_search_url: Option<&str>) -> Result<UserConfig, DbError>`

- [ ] **Step 1: Write failing DB tests in `src/db/mod.rs`**

Add tests in `src/db/mod.rs` (`mod tests`):
- `user_config_defaults_empty_and_persists_per_user`: creates two users (`alice`, `bob`), asserts `get_user_config` returns `UserConfig { fallback_search_url: None }` for both; calls `save_user_config(alice.user_id, Some("https://search.example.com/?q=%s"))`; asserts `alice` reads back `Some("https://search.example.com/?q=%s")` while `bob` still reads `None`; updates `alice` to a second URL and asserts update; clears `alice` with `None` and asserts `None`.

- [ ] **Step 2: Run the new DB test to verify it fails**

Run: `cargo test user_config_defaults_empty_and_persists_per_user`
Expected: FAIL to compile (`get_user_config` / `save_user_config` / `UserConfig` not found).

- [ ] **Step 3: Add `v0000005` migrations and update `full_schema.sql` for SQLite and PostgreSQL**

Create `db/sqlite/migration_v0000005.sql`:
```sql
CREATE TABLE IF NOT EXISTS user_config (
    user_id INTEGER PRIMARY KEY REFERENCES users(user_id) ON DELETE CASCADE,
    fallback_search_url VARCHAR(512),
    updated_on TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP
);
```

Create `db/postgres/migration_v0000005.sql`:
```sql
CREATE TABLE IF NOT EXISTS golinks.user_config (
    user_id INTEGER PRIMARY KEY REFERENCES golinks.users(user_id) ON DELETE CASCADE,
    fallback_search_url VARCHAR(512),
    updated_on TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP
);
```

Append the matching `CREATE TABLE IF NOT EXISTS ...` block to `db/sqlite/full_schema.sql` and `db/postgres/full_schema.sql`.

- [ ] **Step 4: Update migration tests in `src/db/migrations.rs`**

- In `applies_pending_migrations_in_order` and `failed_migration_rolls_back_records_failure_and_blocks_next_startup`: bump synthetic versions from `v0000005`/`v0000006` to `v0000006`/`v0000007` (and expected list `["v0000005", "v0000006", "v0000007"]`).
- In `upgrades_v0000002_sqlite_database_to_v0000003_preserving_links`: update expected versions to `["v0000002", "v0000003", "v0000004", "v0000005"]` and verify inserting into `user_config` for `user_id = 1` succeeds.
- In `embedded_postgres_schema_contains_golinks_schema_and_tables`: update `latest_version` assertion to `"v0000005"` and assert `spec.full_schema.contains("golinks.user_config")`.

- [ ] **Step 5: Implement `UserConfig`, `get_user_config`, and `save_user_config` in `src/db/mod.rs`**

- `get_user_config(user_id)`: `SELECT fallback_search_url FROM user_config WHERE user_id = ?` (`$1` for Postgres); returns `UserConfig::default()` if no row exists.
- `save_user_config(user_id, fallback_search_url)`: upsert into `user_config (user_id, fallback_search_url, updated_on)` with `ON CONFLICT (user_id) DO UPDATE SET fallback_search_url = EXCLUDED.fallback_search_url, updated_on = CURRENT_TIMESTAMP`, returning `UserConfig { fallback_search_url: fallback_search_url.map(str::to_owned) }`.

- [ ] **Step 6: Run DB and migration tests to verify they pass**

Run: `cargo test db::`
Expected: PASS (all DB and migration tests green, zero warnings).

- [ ] **Step 7: Commit**

```bash
git add db/sqlite/full_schema.sql db/sqlite/migration_v0000005.sql db/postgres/full_schema.sql db/postgres/migration_v0000005.sql src/db/migrations.rs src/db/mod.rs
git commit -m "feat(db): add user_config table and fallback_search_url persistence"
```

---

### Task 2: Validation, `getConfig`/`saveConfig` APIs, and Fallback Redirect

**Files:**
- Modify: `Cargo.toml`
- Modify: `src/main.rs`

**Interfaces:**
- Consumes from Task 1: `UserConfig`, `Database::get_user_config`, `Database::save_user_config`.
- Produces HTTP API on `/`:
  - `GET /?action=getConfig` → `200 OK` `{ "fallbackSearchUrl": "" | "https://..." }` (or `401` `{ "error": "Unauthorized", "oidcEnabled": bool }`)
  - `POST /?action=saveConfig` with `{ "fallbackSearchUrl": string }` → `200 OK` `{ "fallbackSearchUrl": "" | "https://..." }` (or `400` `{ "error": "..." }` / `401`)
- Produces helper in `src/main.rs`:
  - `fn validate_fallback_search_url(raw: &str) -> Result<Option<String>, &'static str>`

- [ ] **Step 1: Add `url = "2"` to `Cargo.toml`**

Add `url = "2"` under `[dependencies]` in `Cargo.toml` (already present in `Cargo.lock` as `2.5.8`).

- [ ] **Step 2: Write failing unit and integration tests in `src/main.rs`**

Add tests in `src/main.rs` (`mod tests`):
1. `validate_fallback_search_url_rules`:
   - `""` and `"   "` → `Ok(None)`
   - `"https://search.example.com/?q=%s"` and `"http://search.example.com/q/%s"` → `Ok(Some(...))`
   - Rejects (`Err`): missing `%s` (`"https://search.example.com/?q=test"`), non-http scheme (`"javascript:alert(%s)"`, `"ftp://example.com/%s"`), missing host (`"https:///search?q=%s"`), malformed URL (`"not a url %s"`), and > 512 chars.
2. `config_api_get_save_validate_and_clear`:
   - Unauthenticated `GET /?action=getConfig` and `POST /?action=saveConfig` return `401` with security headers.
   - Authenticated `GET /?action=getConfig` initially returns `{"fallbackSearchUrl":""}` and refreshes session cookie.
   - Authenticated `POST /?action=saveConfig` with invalid URL returns `400`.
   - Authenticated `POST /?action=saveConfig` with `"https://search.example.com/?q=%s"` returns `200` with `{"fallbackSearchUrl":"https://search.example.com/?q=%s"}`, persisted on subsequent `GET /?action=getConfig`.
   - Authenticated `POST /?action=saveConfig` with `""` clears it back to `""`.
3. `redirect_miss_uses_fallback_search_url_when_configured`:
   - With fallback URL `https://search.example.com/?q=%s` saved:
     - Single-word miss `/unknown` → `302` to `https://search.example.com/?q=unknown`, no `golinks_pending_query` cookie, session cookie refreshed, security headers present.
     - Multi-word miss `/rust%20axum%20guide` → `302` to `https://search.example.com/?q=rust+axum+guide`.
     - Special chars & raw query string `/c%2B%2B%20%26%20rust?a=1&b=2` → `302` to `https://search.example.com/?q=c%2B%2B+%26+rust%3Fa%3D1%26b%3D2`.
     - Matched keyword `/docs` → still `302` to `https://docs.example.com` (not fallback).
     - Matched parameterized keyword `/google%20hello` → still `302` to `https://www.google.com/search?q=hello`.
   - After clearing fallback URL (`""`), `/unknown%20arg` again redirects to `/#/edit/unknown` and sets `golinks_pending_query`.
4. `fallback_search_url_is_isolated_per_user`:
   - Two users in DB (`alice` with fallback URL, `bob` without); verify `alice`'s miss redirects to her fallback URL while `bob`'s miss redirects to `/#/edit/...` and `bob`'s `getConfig` returns `""`.

- [ ] **Step 3: Run the new tests to verify they fail**

Run: `cargo test validate_fallback_search_url_rules config_api_get_save_validate_and_clear redirect_miss_uses_fallback_search_url_when_configured fallback_search_url_is_isolated_per_user`
Expected: FAIL (`validate_fallback_search_url` not defined).

- [ ] **Step 4: Implement validation, config handlers, and fallback redirect in `src/main.rs`**

- Add `SaveConfigRequest { fallback_search_url: String }` (`#[serde(rename_all = "camelCase")]`).
- Implement `validate_fallback_search_url(raw: &str) -> Result<Option<String>, &'static str>`:
  - `let trimmed = raw.trim();`
  - If `trimmed.is_empty()` → `Ok(None)`.
  - If `trimmed.chars().count() > MAX_LINK_TARGET_CHARS` → `Err("Fallback search URL must be at most 512 characters.")`.
  - If `!trimmed.contains("%s")` → `Err("Fallback search URL must contain '%s'.")`.
  - Parse with `url::Url::parse(trimmed)`: require `matches!(parsed.scheme(), "http" | "https")` and `parsed.has_host()`, else `Err("Fallback search URL must be a valid http:// or https:// URL.")`.
  - Return `Ok(Some(trimmed.to_string()))`.
- In `handle_root_get`: add `Some("getConfig")` branch (authenticate, `state.db.get_user_config(user.user_id)`, return `{ "fallbackSearchUrl": cfg.fallback_search_url.unwrap_or_default() }` with refreshed cookie).
- In `handle_root_post`: add `"saveConfig"` branch (authenticate, deserialize `SaveConfigRequest`, validate via `validate_fallback_search_url`, `state.db.save_user_config(user.user_id, validated.as_deref())`, return `{ "fallbackSearchUrl": cfg.fallback_search_url.unwrap_or_default() }` with refreshed cookie).
- In `handle_redirect`: inside `Ok(None)` of `get_link_target`:
  - Call `state.db.get_user_config(user.user_id).await` (returning 500 on DB error).
  - If `Some(fallback_template)`:
    - Build `raw_input`: `trimmed` if `uri.query()` is `None`, else `format!("{trimmed}?{q}")`.
    - `let decoded = percent_decode_str(&raw_input).decode_utf8_lossy();`
    - `let encoded: String = form_urlencoded::byte_serialize(decoded.as_bytes()).collect();`
    - `let target = fallback_template.replace("%s", &encoded);`
    - Return `with_set_cookie((StatusCode::FOUND, [(header::LOCATION, target)]).into_response(), refreshed_cookie)`.
  - Otherwise keep existing `/#/edit/{encoded_key}` + `golinks_pending_query` behavior unchanged.

- [ ] **Step 5: Run full Rust build and test suite**

Run: `cargo build && cargo test`
Expected: PASS with zero compiler warnings.

- [ ] **Step 6: Commit**

```bash
git add Cargo.toml Cargo.lock src/main.rs
git commit -m "feat: add getConfig/saveConfig APIs and fallback search URL redirect"
```

---

### Task 3: Frontend Settings Page, Gear Icon, and Documentation

**Files:**
- Modify: `frontend/src/api.js`
- Create: `frontend/src/components/Settings.jsx`
- Modify: `frontend/src/components/LinkList.jsx`
- Modify: `frontend/src/App.jsx`
- Modify: `frontend/src/styles.css`
- Modify: `AGENTS.md`
- Modify: `MEMORY.md`
- Modify: `README.md`

**Interfaces:**
- Consumes from Task 2: `GET /?action=getConfig`, `POST /?action=saveConfig`.
- Produces in `frontend/src/api.js`:
  - `export async function getConfig()` → `Promise<{ fallbackSearchUrl: string }>`
  - `export async function saveConfig({ fallbackSearchUrl })` → `Promise<{ fallbackSearchUrl: string }>`
- Produces route in `frontend/src/App.jsx`:
  - `/settings` → `<Settings onUnauthorized={handleUnauthorized} />`

- [ ] **Step 1: Add `getConfig` and `saveConfig` to `frontend/src/api.js`**

Follow the exact error-handling pattern of `getLinks`/`saveLink` (`credentials: 'same-origin'`, `401` → `throw new UnauthorizedError(data.oidcEnabled)`, non-OK → `throw new Error(data.error || ...)`), returning `{ fallbackSearchUrl: data.fallbackSearchUrl || '' }`.

- [ ] **Step 2: Create `frontend/src/components/Settings.jsx`**

- Loads initial value from `getConfig()` on mount (shows loading state while fetching; redirects/delegates via `onUnauthorized(err.oidcEnabled)` on `UnauthorizedError`).
- Form inside `.page-shell` + `.card.edit-card` matching `EditLink.jsx`:
  - Heading: `Settings`
  - Field: `Fallback Search URL` (`id="fallback-search-url"`, `type="text"`, `maxLength={512}`, placeholder `https://search.example.com/?q=%s`)
  - Helper text: explains that when set, unmatched go-links redirect here with `%s` replaced by the full query (allowing `golinks` to be used as the browser's default search engine), and leaving it empty restores the default "create link" page.
  - Client-side validation helper `validateFallbackSearchUrl(raw)`:
    - Trims input; empty is valid.
    - Non-empty must be ≤ 512 chars, contain `%s`, and parse via `new URL(trimmed)` with `protocol === 'http:' || protocol === 'https:'` and non-empty `hostname`.
  - Shows inline `.error` (`role="alert"`) on validation/save error, and `.status-message` (`role="status"`) `"Settings saved."` on save success (cleared when user edits the input).
  - Actions: `Back` (`btn btn-secondary` → `navigate('/')`) and `Save` (`btn btn-primary`, disabled while loading/saving).

- [ ] **Step 3: Add gear icon button to `frontend/src/components/LinkList.jsx` and wire `/settings` in `frontend/src/App.jsx`**

- In `LinkList.jsx` header: wrap the right-side controls in `<div className="header-actions">` containing an icon button (`className="btn btn-secondary btn-icon"`, `aria-label="Settings"`, `title="Settings"`, inline 18×18 SVG gear icon, `onClick={() => navigate('/settings')}`) next to the existing **New** button.
- In `App.jsx`: import `Settings` and add `<Route path="/settings" element={<Settings onUnauthorized={handleUnauthorized} />} />`.

- [ ] **Step 4: Add CSS styles in `frontend/src/styles.css`**

Add `.header-actions` (`display: flex; align-items: center; gap: 0.5rem;`), `.btn-icon` (square icon button matching `.btn` height with centered SVG), and `.status-message` (subtle success text styling matching the light/dark palette).

- [ ] **Step 5: Build frontend and verify zero errors**

Run: `npm --prefix frontend run build`
Expected: `frontend/dist/index.html` built cleanly with no errors.

- [ ] **Step 6: Update `AGENTS.md`, `MEMORY.md`, and `README.md`**

- `AGENTS.md`: document `user_config` table + `migration_v0000005.sql`, `getConfig`/`saveConfig` actions on `/`, `/#/settings` route, and fallback search URL redirect behavior.
- `MEMORY.md`: add entry for `user_config` schema (`v0000005`), per-user fallback search URL, and `/#/settings` UI.
- `README.md`: document the Configuration/Settings page and how to configure `golinks` as a browser's default search engine with a fallback search URL.

- [ ] **Step 7: Run full verification (`cargo build`, `cargo test`, `npm --prefix frontend run build`)**

Run: `cargo build && cargo test && npm --prefix frontend run build`
Expected: All builds and tests pass with zero warnings.

- [ ] **Step 8: Commit**

```bash
git add frontend/src/api.js frontend/src/App.jsx frontend/src/components/LinkList.jsx frontend/src/components/Settings.jsx frontend/src/styles.css AGENTS.md MEMORY.md README.md
git commit -m "feat(ui): add Settings page with gear icon and fallback search URL config"
```
