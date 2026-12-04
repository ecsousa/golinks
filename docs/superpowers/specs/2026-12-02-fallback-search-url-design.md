# Per-User Configuration Page & Fallback Search URL

## Intent & Why
Allow users to configure `golinks` as their browser's default search engine. When an incoming request matches a saved go-link keyword, it redirects normally; when it misses, `golinks` falls back to the user's preferred search engine instead of sending them to the "create link" page.

## Goals, Non-Goals, Anti-Goals
- **Goals:**
  - Add a per-user Configuration / Settings page accessible via a gear icon on the main page (`/#/` → `/#/settings`).
  - Support an initial per-user setting: `fallbackSearchUrl` (persisted in SQLite and PostgreSQL).
  - Allow empty `fallbackSearchUrl` (preserves existing miss behavior: redirect to `/#/edit/<key>` with suggestions and `golinks_pending_query` cookie).
  - Validate non-empty values as valid `http://` or `https://` URLs containing `%s` (max 512 chars).
  - On link miss when `fallbackSearchUrl` is set, redirect (`302 Found`) to the fallback URL with `%s` replaced by the form-URL-encoded full user input (decoded path + optional `?query`).
- **Non-Goals:**
  - Server-level / environment-variable fallback search URL defaults.
  - Additional settings beyond `fallbackSearchUrl` in this change.
- **Anti-Goals:**
  - Introducing top-level routes that collide with go-link keywords (must stay on `/` with `?action=...` and frontend `HashRouter`).
  - Breaking existing miss behavior when `fallbackSearchUrl` is unset.

## Constraints
- Preserve all repository invariants in `AGENTS.md`: no path collisions with keywords, `HashRouter` routing, `user_id`-scoped DB queries, matching SQLite & PostgreSQL migrations (`migration_v0000005.sql` + updated `full_schema.sql`), security headers on every response, and no personal domains/secrets.

## Approaches Considered
1. **Dedicated `user_config` table (Chosen):** `user_config (user_id PK/FK → users ON DELETE CASCADE, fallback_search_url VARCHAR(512), updated_on TIMESTAMP)`. Keeps `users` focused on authentication/identity, provides strong column typing, and gives future settings a clean home. Only queried on link misses and config reads/writes.
2. **Column on `users` table:** Avoids an extra query on link miss, but mixes user preferences into the auth/identity table as settings grow.
3. **Key-value `user_config` table:** Avoids future schema migrations, but sacrifices column-level types/constraints and adds parsing boilerplate.

## Decided Design
- **Database (`db/sqlite/` & `db/postgres/`):**
  - Add `migration_v0000005.sql` and update `full_schema.sql` for both SQLite and PostgreSQL (`golinks.user_config` in PostgreSQL).
  - Schema: `user_id` (PK, FK to `users(user_id) ON DELETE CASCADE`), `fallback_search_url VARCHAR(512)` (nullable), `updated_on TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP`.
- **Backend (`src/db/mod.rs`, `src/main.rs`):**
  - DB methods: `get_user_config(user_id)` and `save_user_config(user_id, fallback_search_url)`.
  - API actions on `/`:
    - `GET /?action=getConfig` → `{ "fallbackSearchUrl": "" | "https://..." }` (authenticated, refreshes session cookie).
    - `POST /?action=saveConfig` with `{ "fallbackSearchUrl": "..." }` → validates, persists (`NULL` when empty/whitespace), returns `{ "fallbackSearchUrl": "..." }`.
  - Validation: trim input; empty is valid (clears setting); non-empty must be ≤ 512 chars, contain `%s`, and parse as a valid `http://` or `https://` URL with a host.
  - Redirect miss (`handle_redirect`): if `get_link_target` returns `None`, query `get_user_config(user.user_id)`. If `fallback_search_url` is `Some(template)`, build the raw user text from the request path (without leading `/`) plus optional `?query`, percent-decode it, form-URL-encode it, substitute `%s`, and return `302 Found` with the refreshed session cookie (no `golinks_pending_query` cookie). Otherwise, fall through to the existing `/#/edit/<encoded_key>` redirect.
- **Frontend (`frontend/src/`):**
  - Add a gear icon button next to **New** in `LinkList.jsx` header navigating to `/#/settings`.
  - Add `/settings` route in `App.jsx` rendering a new `Settings.jsx` component styled consistently with `EditLink.jsx`.
  - `Settings.jsx` loads current config via `getConfig()`, validates client-side (empty or valid `http(s)` URL with `%s`), saves via `saveConfig()`, and displays clear saved/error feedback.

## Left to the Builder
- Exact SVG gear icon and CSS button spacing in `styles.css`.
- Whether to use the `url` crate (already in the dependency tree via `reqwest`/`openidconnect`) directly in `Cargo.toml` for URL parsing.
- Exact unit and integration test coverage for validation, migration, DB persistence, redirect fallback, and multi-user isolation.
