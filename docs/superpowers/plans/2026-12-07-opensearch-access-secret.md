# OpenSearch Per-User `access_secret` Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add a unique per-user `users.access_secret` column and propagate it as `?s=...` from `/` through `/?action=opensearch` into `/?action=opensearchSuggest` so cookie-less OpenSearch clients like Firefox receive personalized suggestions.

**Architecture:** Extend `users` via migration `v0000007` (SQLite + PostgreSQL) with a nullable unique `access_secret VARCHAR(64)` column and race-safe lazy generation (`ensure_user_access_secret`). Rewrite the OpenSearch discovery `<link>` href on authenticated `GET /` responses, validate and propagate `s` in `GET /?action=opensearch`, and authenticate `GET /?action=opensearchSuggest` by `s` when present (falling back to `golinks_auth` cookies only when `s` is omitted).

**Tech Stack:** Rust (Axum 0.8, Tokio, SQLx 0.8 SQLite/PostgreSQL).

**Spec:** `docs/superpowers/specs/2026-12-07-opensearch-access-secret-design.md`

## Global Constraints

- **No path collisions:** All endpoints remain on `/` via `?action=...`.
- **Dual-database parity:** `db/sqlite/migration_v0000007.sql` and `db/postgres/migration_v0000007.sql` (plus both `full_schema.sql` files) must have matching version numbers; PostgreSQL objects live in the `golinks` schema.
- **Strict scoping:** `s` is only accepted on `/?action=opensearch` (to echo validated `s` into the suggestion template) and `/?action=opensearchSuggest` (to resolve suggestions); it never grants access to any other endpoint and never sets/refreshes `golinks_auth`.
- **Single-user & multi-user isolation:** In `SingleUser` mode, `s` must resolve to `active_user_id`; in `Oidc` mode, each user's `s` returns only that user's links and fallback suggestions.
- **Zero warnings:** `cargo build` and `cargo test` must pass with zero compiler warnings.

## Review Focus

- **Unauthenticated `GET /` in single-user mode:** Must never leak `access_secret` in the HTML before login. (Pinned in Task 2.)
- **Explicit invalid/empty `?s=` when a valid cookie is also present:** `GET /?action=opensearchSuggest&q=doc&s=wrong` must return `["doc", []]` rather than silently falling back to cookies, and must not set `Set-Cookie`. (Pinned in Task 2.)
- **Hostile/unvalidated `?s=` on `GET /?action=opensearch`:** `GET /?action=opensearch&s=evil"><script>` must be rejected by DB lookup and omitted from the emitted XML. (Pinned in Task 2.)
- **Concurrent first-access generation of `access_secret`:** Simultaneous calls to `ensure_user_access_secret(user_id)` must return the same persisted 64-char hex secret without failing or overwriting each other. (Pinned in Task 1.)
- **Privilege escalation check:** Passing `?s=<valid>` to `GET /?action=getLinks`, `GET /?action=getConfig`, or `GET /docs` without a cookie must still be rejected/redirected as unauthenticated. (Pinned in Task 2.)

---

### Task 1: Database Migration `v0000007` & `access_secret` User Methods

**Files:**
- Create: `db/sqlite/migration_v0000007.sql`
- Create: `db/postgres/migration_v0000007.sql`
- Modify: `db/sqlite/full_schema.sql:8-15`
- Modify: `db/postgres/full_schema.sql:10-17`
- Modify: `src/db/mod.rs` (add `ensure_user_access_secret` and `get_user_by_access_secret` + unit tests)
- Modify: `src/db/migrations.rs` (update expected latest version to `v0000007` and synthetic future versions to `v0000008`/`v0000009`)

**Interfaces:**
- Produces:
  - `Database::ensure_user_access_secret(&self, user_id: i32) -> Result<String, DbError>`
  - `Database::get_user_by_access_secret(&self, secret: &str) -> Result<Option<User>, DbError>`

- [ ] **Step 1: Add failing DB unit test in `src/db/mod.rs`**

Add `user_access_secret_generates_uniquely_handles_concurrency_and_rotates_when_cleared` testing:
- First call to `ensure_user_access_secret(alice.user_id)` returns a 64-char hex string; second call returns the exact same string.
- `ensure_user_access_secret(bob.user_id)` returns a distinct 64-char hex string.
- Concurrent `tokio::join!` calls to `ensure_user_access_secret` for a fresh user return the identical secret.
- `get_user_by_access_secret(&alice_secret)` returns `Some(alice)`; empty/whitespace/unknown returns `None`.
- Clearing `access_secret` to `NULL` (or `''`) via SQL causes the next `ensure_user_access_secret` to generate a new distinct secret and invalidates the old one.

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test user_access_secret_generates_uniquely`
Expected: FAIL (methods not yet defined).

- [ ] **Step 3: Create migration `v0000007`, update schemas, implement DB methods, and update `migrations.rs` version assertions**

- `db/sqlite/migration_v0000007.sql`:
  `ALTER TABLE users ADD COLUMN access_secret VARCHAR(64);`
  `CREATE UNIQUE INDEX IF NOT EXISTS idx_users_access_secret_unique ON users(access_secret);`
- `db/postgres/migration_v0000007.sql`:
  `ALTER TABLE golinks.users ADD COLUMN IF NOT EXISTS access_secret VARCHAR(64);`
  `CREATE UNIQUE INDEX IF NOT EXISTS idx_users_access_secret_unique ON golinks.users(access_secret);`
- Update `users` table + unique index in both `full_schema.sql` files.
- Implement `ensure_user_access_secret` (race-safe `WHERE user_id = ? AND (access_secret IS NULL OR TRIM(access_secret) = '')`, retrying up to 5 times on unique conflict) and `get_user_by_access_secret` (reject empty/whitespace, verify via `auth::constant_time_eq`) in `src/db/mod.rs`.
- Update `src/db/migrations.rs` assertions from `v0000006` to `v0000007` (and synthetic future migrations to `v0000008`/`v0000009`).

- [ ] **Step 4: Run DB tests to verify pass**

Run: `cargo test db::`
Expected: PASS with zero warnings.

- [ ] **Step 5: Commit**

```bash
git add db/sqlite/ db/postgres/ src/db/mod.rs src/db/migrations.rs
git commit -m "feat(db): add unique users.access_secret column (migration v0000007)"
```

---

### Task 2: Propagate `s` Through `/` and `/?action=opensearch` & Authenticate `/?action=opensearchSuggest`

**Files:**
- Modify: `src/opensearch.rs`
- Modify: `src/main.rs`

**Interfaces:**
- Consumes:
  - `Database::ensure_user_access_secret`, `Database::get_user_by_access_secret` (Task 1)
- Produces:
  - `opensearch::render_opensearch_xml(origin: &str, favicon_content_type: &str, access_secret: Option<&str>) -> String`
  - `opensearch::inject_opensearch_access_secret(html: &str, access_secret: &str) -> String`
  - Authenticated `GET /` serves HTML with `href="/?action=opensearch&amp;s=<access_secret>"`
  - `GET /?action=opensearch[&s=...]` emits `&amp;s=<access_secret>` in the suggestion template when `s` or session auth resolves a valid user
  - `GET /?action=opensearchSuggest&q=...[&s=...]` authenticates via `s` when provided, or via `golinks_auth` cookie when `s` is omitted

- [ ] **Step 1: Add failing unit tests in `src/opensearch.rs` and integration tests in `src/main.rs`**

- In `src/opensearch.rs`:
  - Update `render_opensearch_xml` test to assert both `None` (no `&amp;s=`) and `Some("abc123")` (`&amp;s=abc123` in suggestion URL, plus XML escaping of special chars).
  - Add `inject_opensearch_access_secret_rewrites_discovery_link_href`.
- In `src/main.rs`:
  1. `root_html_injects_access_secret_only_when_authenticated`: unauthenticated `GET /` has `href="/?action=opensearch"` without `s=`; authenticated `GET /` has `href="/?action=opensearch&amp;s=<64-char-hex>"` and returns the same secret across reloads.
  2. `opensearch_xml_embeds_validated_access_secret_from_query_or_cookie_and_ignores_invalid`: unauthenticated `GET /?action=opensearch&s=<valid>` embeds `&amp;s=<valid>`; `GET /?action=opensearch&s=evil"><script>` omits `s=`; authenticated `GET /?action=opensearch` (no `s` param) embeds `&amp;s=<secret>`.
  3. `opensearch_suggest_authenticates_via_access_secret_without_cookies_and_scopes_strictly`:
     - Cookie-less `GET /?action=opensearchSuggest&q=doc&s=<valid>` returns `200 OK` `["doc", ["docs"]]` with NO `Set-Cookie` header.
     - `GET /?action=opensearchSuggest&q=doc&s=wrong` returns `200 OK` `["doc", []]` even when a valid `golinks_auth` cookie is also sent, with NO `Set-Cookie`.
     - Omitting `s` with a valid cookie still works and refreshes `Set-Cookie`.
     - Passing `?s=<valid>` to `GET /?action=getLinks`, `GET /?action=getConfig`, or `GET /docs` without cookies still fails/redirects as unauthenticated.
  4. `oidc_opensearch_access_secret_isolates_users`: under `oidc_test_state()`, Alice's `s` suggests only Alice's links and Bob's `s` suggests only Bob's links.

- [ ] **Step 2: Run new tests to verify they fail**

Run: `cargo test -- opensearch root_html_injects_access_secret`
Expected: FAIL.

- [ ] **Step 3: Implement `src/opensearch.rs` and `src/main.rs` wiring**

- Update `render_opensearch_xml` and add `inject_opensearch_access_secret` in `src/opensearch.rs`.
- Add `s: Option<String>` to `RootQuery` and a helper `authenticate_access_secret(&AppState, &str) -> Result<Option<User>, Response>` in `src/main.rs` (enforcing `user.user_id == active_user_id` in `SingleUser` mode).
- Wire `GET /`, `GET /?action=opensearch`, and `GET /?action=opensearchSuggest` per spec.

- [ ] **Step 4: Run full Rust build & test suite**

Run: `cargo build && cargo test`
Expected: PASS with zero compiler warnings.

- [ ] **Step 5: Commit**

```bash
git add src/opensearch.rs src/main.rs
git commit -m "feat(opensearch): support per-user access_secret (?s=) for cookie-less suggestions"
```

---

### Task 3: Documentation Update (`AGENTS.md`, `MEMORY.md`, `README.md`)

**Files:**
- Modify: `AGENTS.md`
- Modify: `MEMORY.md`
- Modify: `README.md`

- [ ] **Step 1: Update `AGENTS.md`, `MEMORY.md`, and `README.md`**

- Document `migration_v0000007.sql` (`users.access_secret`), its strict scoping to OpenSearch suggestions only (`?s=...`), `GET /` HTML link injection, `/?action=opensearch`, `/?action=opensearchSuggest`, and note in `README.md` that Firefox works via OpenSearch discovery without manual workaround.

- [ ] **Step 2: Run final verification**

Run: `cargo build && cargo test`
Expected: PASS with zero warnings.

- [ ] **Step 3: Commit**

```bash
git add AGENTS.md MEMORY.md README.md
git commit -m "docs: document per-user OpenSearch access_secret (migration v0000007)"
```
