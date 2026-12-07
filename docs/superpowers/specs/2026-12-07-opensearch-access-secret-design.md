# OpenSearch Per-User `access_secret` Design

## Intent & Why

Firefox intentionally sends address-bar OpenSearch suggestion requests anonymously (without cookies) for privacy, causing `GET /?action=opensearchSuggest` to treat Firefox requests as unauthenticated and return empty suggestions. Adding a dedicated, narrowly-scoped per-user `access_secret` column on `users` and passing it as `?s=<access_secret>` from the authenticated main page through `/?action=opensearch` into the suggestion URL enables personalized go-link + fallback suggestions in Firefox (and any other cookie-less OpenSearch client) without exposing login credentials or session cookies.

## Goals

- Add a nullable, unique `access_secret VARCHAR(64)` column on `users` via migration `v0000007` (SQLite + PostgreSQL).
- Lazily generate a random 64-character hex `access_secret` on first user access when `NULL` or empty (race-safe, unique across users).
- Inject `&amp;s=<access_secret>` into the OpenSearch discovery `<link rel="search" ...>` tag on authenticated `GET /` responses, propagate it into the `application/x-suggestions+json` template in `GET /?action=opensearch`, and authenticate `GET /?action=opensearchSuggest` via `s` when provided (falling back to `golinks_auth` cookies when `s` is omitted).

## Non-Goals & Anti-Goals

- **Non-goal:** UI button for manual `access_secret` rotation (clearing `access_secret` in the DB rotates it automatically on next access, matching `user_secret`).
- **Anti-goal:** Accepting `s` for login, redirects, link CRUD, config APIs, or minting/refreshing `golinks_auth` cookies.
- **Anti-goal:** Leaking `access_secret` on unauthenticated `GET /` responses or echoing unvalidated `s` values into OpenSearch XML.

## Constraints

- **No path collisions:** All endpoints remain on `/` via `?action=...`.
- **Dual-database parity:** `migration_v0000007.sql` and `full_schema.sql` must stay in sync across `db/sqlite/` and `db/postgres/` (`golinks` schema).
- **Multi-user isolation & single-user enforcement:** `s` resolves strictly to the owning `user_id`, and in `SingleUser` mode additionally requires `user.user_id == active_user_id`.
- **Constant-time verification:** Verify `access_secret` using `auth::constant_time_eq` (rejecting empty values).

## Approaches Considered

1. **Narrowly-scoped `users.access_secret` propagated `/` → `/?action=opensearch` → `/?action=opensearchSuggest` (Picked):**
   - Works reliably in Firefox even when both the OpenSearch XML fetch and suggestion fetches omit cookies, while keeping `user_secret` / `golinks_auth` cookies strictly out of URLs.
2. **Relying on cookies on `/?action=opensearch` only (Rejected):**
   - Firefox may fetch the OpenSearch XML anonymously as well, which would fail to embed `s` in the suggestion template.

## Decided Behavior

1. **Database (`migration_v0000007.sql`):**
   - `ALTER TABLE users ADD COLUMN access_secret VARCHAR(64);` + `CREATE UNIQUE INDEX IF NOT EXISTS idx_users_access_secret_unique ON users(access_secret);` (in `golinks` schema for PostgreSQL).
   - `Database::ensure_user_access_secret(user_id)` returns the existing non-empty `access_secret` or atomically sets a freshly generated 64-char hex CSPRNG token (`WHERE user_id = ? AND (access_secret IS NULL OR TRIM(access_secret) = '')`), retrying on unique collision or concurrent update.
   - `Database::get_user_by_access_secret(secret)` returns `Ok(None)` for empty/whitespace input, otherwise fetches by `access_secret` and verifies via `auth::constant_time_eq`.
2. **Main Page (`GET /`):**
   - When authenticated (single-user or OIDC), calls `ensure_user_access_secret(user.user_id)` and rewrites `href="/?action=opensearch"` to `href="/?action=opensearch&amp;s=<access_secret>"`.
   - When unauthenticated (single-user), serves the unmodified HTML with `href="/?action=opensearch"`.
3. **OpenSearch XML (`GET /?action=opensearch`):**
   - If `?s=<val>` is present, validates it via `get_user_by_access_secret` (plus `active_user_id` check in single-user mode); if valid, appends `&amp;s=<val>` to the `application/x-suggestions+json` template URL.
   - Otherwise, if authenticated via `golinks_auth` cookie, calls `ensure_user_access_secret` and appends `&amp;s=<secret>` (refreshing the session cookie).
   - Otherwise omits `&amp;s=...`.
4. **Suggestions (`GET /?action=opensearchSuggest`):**
   - If `s` is present in the query string, authenticates exclusively via `access_secret` (no cookie fallback, no `Set-Cookie` refresh); invalid/empty `s` returns `200 OK` `[q, []]`.
   - If `s` is omitted, uses existing `golinks_auth` cookie authentication with sliding-window refresh.
