# Design: "Did you mean?" Suggestions on Missed Golink Lookups

## Intent & Why

When a user triggers a golink lookup (`/<keyword>` or `/<keyword>%20<param>`) for a keyword that does not exist, `golinks` currently redirects to the **New Link** page (`/#/edit/<keyword>`) and discards any `%s` query parameter. Often the user made a small typo (`gogle` → `google`) or typed a partial name (`doc` → `docs`, `api-docs`) and wants to reach the intended link quickly rather than create a duplicate.

This feature keeps the existing **New Link** workflow intact while surfacing up to 3 similar existing keywords in a **"Did you mean?"** section on that page. Selecting a suggestion redirects the user to the target link—preserving any `%s` query parameter they typed—while keeping the browser address bar clean at `/#/edit/<keyword>`.

## Goals, Non-Goals & Anti-Goals

### Goals
- Preserve the existing miss flow: landing on `/#/edit/<keyword>` with the typed keyword prefilled in the **New Link** form.
- Show a **"Did you mean?"** section on the **New Link** page with at most **3** most similar existing keywords for the authenticated user, catching both **typos** (edit distance / transpositions) and **partial matches** (prefix / substring).
- Hide the **"Did you mean?"** section completely when no similar keywords exist (or when editing an existing link, opening `/#/edit` with no keyword, or navigating manually to `/#/edit/<keyword>`).
- Clicking a suggestion redirects as if the user had originally matched that keyword, preserving any `%s` substitution parameter.
- Keep the browser URL clean at `/#/edit/<keyword>` (no query parameters or extra path segments).
- Offload similarity candidate filtering and ranking to the **database and Rust backend**, avoiding scanning/retrieving all of a user's links from the DB.

### Non-Goals
- Auto-redirecting on a close match (user must explicitly choose a suggestion).
- Live "Did you mean?" updates while typing in the **Link Keyword** input on `/#/edit` or `/#/edit/<keyword>` (tied to the missed route keyword).
- Matching against target URLs or tags (keyword similarity only).
- Requiring database extensions such as PostgreSQL `pg_trgm`.

### Anti-Goals
- Cluttering `/#/edit/<keyword>` with `?q=...` or extra path segments, even briefly.
- Breaking top-level `/<keyword>` routing by introducing non-root API routes.
- Leaking suggestions or pending query parameters across users or across unrelated misses.

## Constraints

- **Routing invariant:** All backend API endpoints live on `/` differentiated by `?action=...`. Top-level paths belong exclusively to go-links (except `/favicon.ico`). Client routing stays on `HashRouter` (`/#/edit/:keyword`).
- **Database parity:** Schema changes must be reflected in both `db/sqlite/full_schema.sql` and `db/postgres/full_schema.sql` plus matching `migration_v0000004.sql` files (PostgreSQL objects live in the `golinks` schema).
- **Multi-user isolation:** All candidate queries and suggestions must be strictly scoped by `user_id`.
- **Security headers & cookies:** Keep `Referrer-Policy: no-referrer`, `Cache-Control: no-store`, `X-Content-Type-Options: nosniff` on all responses, and honor `GOLINKS_SECURE_COOKIE` (`; Secure` when true) on any new cookie.
- **Privacy:** Use only generic placeholder domains/keywords in tests and docs.

## Approaches Considered

### 1. Carrying the `%s` Parameter Across the 302 Miss
- **Option 1 — Short-lived client-readable cookie (`golinks_pending_query`) [Selected]:** On every miss in `handle_redirect`, set a short-lived cookie (`Path=/; SameSite=Lax; Max-Age=60`, plus `; Secure` when `state.secure_cookie` is true) storing the missed keyword and raw parameter (`rest: ""` when no `%s` parameter was provided). `EditLink` reads the cookie if it matches `routeKeyword`, clears it, and persists `{ key, rest }` into the current history entry's `location.state.missContext` so browser Back preserves both "Did you mean?" and the `%s` parameter while manual `/#/edit/<keyword>` visits stay clean.
  - *Trade-off:* Simplest and keeps `getLinks` decoupled from transient redirect state. Not `HttpOnly` (JS reads it), which is acceptable because it only holds the user's own search text for seconds, never a secret.
- **Option 2 — `HttpOnly` cookie returned via `getLinks`:** Same cookie, marked `HttpOnly`, read and cleared by `GET /?action=getLinks`.
  - *Trade-off:* Keeps all cookies `HttpOnly`, but couples `getLinks` to transient redirect state.
- **Dropped — Query parameter stripped via `history.replaceState`:** Briefly exposes the parameter in the address bar and browser history, violating the clean-URL constraint.

### 2. Where and How Similarity Matching Runs
- **Option 1 — DB-indexed bigram table (`link_grams`) + Rust ranking [Selected]:** Store lowercase 2-character grams per link in a `link_grams(user_id, link_id, gram)` table indexed on `(user_id, gram)`. A new `GET /?action=suggestLinks&keyword=<kw>` endpoint queries the DB for the top candidate links by gram overlap (no full user table scan), then scores those candidates in Rust using Damerau-Levenshtein + prefix/substring similarity and returns at most 3 matches above threshold.
  - *Trade-off:* Works identically on SQLite and PostgreSQL with zero extensions, avoids retrieving all links from the DB, and adds at most 31 tiny rows per 32-char keyword. Small extra write/migration work; 1-char queries use a `LIKE` fallback.
- **Option 2 — Per-user DB scan + Rust ranking:** Query all `(link_keyword, link_target)` rows for `user_id` and score in Rust.
  - *Trade-off:* No schema change, but retrieves every link for the user on every miss.
- **Dropped — Client-side matching in React:** Does not offload work to the backend/DB.

## Decided Design

### Database Schema (`migration_v0000004.sql` + `full_schema.sql`)
- Add table `link_grams` (in `golinks` schema for PostgreSQL, default schema for SQLite):
  - `user_id INTEGER NOT NULL REFERENCES users(user_id) ON DELETE CASCADE`
  - `link_id INTEGER NOT NULL REFERENCES links(link_id) ON DELETE CASCADE`
  - `gram VARCHAR(2) NOT NULL` (lowercase 2-char bigram of `link_keyword`)
  - `PRIMARY KEY (link_id, gram)`
- Add index `idx_link_grams_user_gram ON link_grams(user_id, gram)`.
- `migration_v0000004.sql` backfills `link_grams` for existing `links` rows in both SQLite and PostgreSQL using a `WITH RECURSIVE` CTE over `LOWER(link_keyword)` (deduplicated via `ON CONFLICT DO NOTHING` / `INSERT OR IGNORE`).
- `Database::save_link` updates `link_grams` inside the same transaction whenever a link is created or its keyword is renamed (delete old grams for `link_id` + insert deduplicated lowercase bigrams for the new keyword). `Database::delete_link` relies on `ON DELETE CASCADE`.

### Backend API & Redirect Flow
- **`handle_redirect` (on miss):**
  - Still redirects `302 Found` to `/#/edit/<encoded_key>` and refreshes `golinks_auth`.
  - Always appends `Set-Cookie` for `golinks_pending_query` (`Path=/; SameSite=Lax; Max-Age=60`, plus `; Secure` when `state.secure_cookie` is true) encoding `{"key": link_key, "rest": rest_raw}` (`rest` is `""` when no `%s` parameter was provided) so the frontend distinguishes actual miss redirects from manual `/#/edit/<keyword>` visits.
- **`GET /?action=suggestLinks&keyword=<kw>`:**
  - Requires a valid `golinks_auth` session (returns `401` JSON with `oidcEnabled` when unauthenticated, refreshes `golinks_auth` on success).
  - Extracts lowercase deduplicated bigrams from `keyword`:
    - If `keyword` has >= 2 chars: queries `link_grams JOIN links` scoped to `user_id`, `WHERE g.gram IN (...)`, `GROUP BY l.link_id, l.link_keyword, l.link_target ORDER BY COUNT(*) DESC LIMIT 25`.
    - If `keyword` has 1 char: queries `links` scoped to `user_id` with case-insensitive prefix/substring `LIKE` (`LIMIT 25`).
  - Scores candidates in Rust combining **Damerau-Levenshtein edit distance** (catches typos and adjacent transpositions) and **prefix/substring match** (catches partial keywords), excluding exact matches and filtering out weak/unrelated matches below a similarity threshold.
  - Returns `200 OK` JSON: `{ "suggestions": [ { "key": "...", "target": "..." }, ... ] }` with at most 3 entries sorted best-first.

### Frontend (`EditLink` & `api.js`)
- `api.js` adds `suggestLinks(keyword)` calling `GET /?action=suggestLinks&keyword=<encoded>`.
- On `EditLink`, when `!isExisting && routeKeyword`:
  - Reads `golinks_pending_query` from `document.cookie` (falling back to the current history entry's `location.state.missContext` when returning via browser Back), verifies the stored key matches `routeKeyword`, saves the miss context (`{ key, rest }`) in component state, immediately expires the cookie, and persists `missContext` into `location.state` via `navigate(location.pathname, { replace: true, state })` so both "Did you mean?" and any `%s` parameter survive Back/Forward navigation while keeping the URL clean at `/#/edit/<keyword>`.
  - Only when arriving from a miss (`missContext` matched `routeKeyword`), calls `suggestLinks(routeKeyword)` (handling `UnauthorizedError` via `onUnauthorized`, and silently hiding suggestions on network error so the New Link form remains usable). Manual visits to `/#/edit/<keyword>` do not show "Did you mean?".
  - When `suggestions.length > 0`, renders a **"Did you mean?"** card above the **New Link** card:
    - Shows a subtle subtitle (e.g., `Redirecting with query: "<decoded>"`) only when a pending `%s` parameter exists.
    - Lists up to 3 clickable items showing the keyword and target URL.
    - Clicking an item navigates the browser (`window.location.assign`) to `/<encoded_key>` or `/<encoded_key>%20<rest_raw>` so `handle_redirect` executes the exact redirect and `%s` substitution logic.

## Left to the Builder

- Exact cookie payload encoding format (e.g., percent-encoded `key` + delimiter + `rest_raw`, or base64url JSON) and safe handling of special characters / oversized values.
- Exact similarity scoring formula, tie-breaking, and cutoff threshold (e.g., Damerau-Levenshtein normalized similarity + prefix/substring bonus, ensuring short typos like `gogle` → `google` and partials like `doc` → `docs` / `api-docs` pass while unrelated strings are excluded).
- Whether to include a lightweight fallback when a 2-char typo query yields 0 bigram candidates (e.g., `LIKE` on first character).
- Exact CSS classes and dark/light theme styling matching `frontend/src/styles.css`.
- Unit and integration tests (Rust unit tests for bigram extraction & similarity ranking, DB migration/backfill + `suggestLinks` tests, HTTP miss-cookie + redirect tests) and updating `AGENTS.md`, `MEMORY.md`, and `README.md`.
