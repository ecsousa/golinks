# Full-Origin OpenSearch Link & `action=search` Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Emit a full origin URL in `<link rel="search">` on `/`, add `GET /?action=search&q={searchTerms}` sharing the redirect/fallback engine with `/<keyword>`, and point the OpenSearch XML `<Url type="text/html">` template to `/?action=search&amp;q={searchTerms}`.

**Architecture:** Replace `inject_opensearch_access_secret` with `inject_opensearch_discovery_url(html, origin, access_secret)` and update `render_opensearch_xml` in `src/opensearch.rs`. In `src/main.rs`, resolve the public origin on `GET /` for both authenticated and unauthenticated HTML responses, extract a shared `resolve_and_redirect` helper from `handle_redirect`, and wire `GET /?action=search&q=...` to it.

**Tech Stack:** Rust (Axum 0.8, Tokio, `form_urlencoded`, `percent_encoding`).

**Spec:** `docs/superpowers/specs/2026-12-08-opensearch-query-search-design.md`

## Global Constraints

- **No path collisions:** `action=search` lives on `GET /?action=search&q=...`; existing `/<keyword>` routing stays unchanged.
- **No secret leaks:** Unauthenticated `GET /` emits `href="{origin}/?action=opensearch"` without `&amp;s=...`.
- **Auth parity:** Unauthenticated `GET /?action=search&q=...` redirects to `/?next=...` (single-user) or OIDC provider (OIDC) with full `path_and_query` preserved.
- **Zero warnings:** `cargo build` and `cargo test` must pass with zero compiler warnings.

## Review Focus

- **Unauthenticated `GET /` with proxy headers or `GOLINKS_PUBLIC_URL`:** Must still rewrite `href="/?action=opensearch"` to `href="https://go.example.com/?action=opensearch"` without leaking `s=`. (Pinned in Task 2.)
- **Special characters (`&`, `?`, `=`, `#`, `%`, `/`) inside `q` on `GET /?action=search&q=...`:** Must NOT be double-decoded by `percent_decode_str` (since Axum's `Query` already URL-decoded `q`), and must be properly `form_urlencoded` when substituted into `%s` or `fallback_search_url`. (Pinned in Task 2.)
- **Missing or whitespace-only `q` on `GET /?action=search`:** Must redirect to `/` (with refreshed cookie), not to `/#/edit/` or fallback search. (Pinned in Task 2.)
- **Miss with parameters on `GET /?action=search&q=unknown+arg` when fallback is unset:** Must redirect to `/#/edit/unknown` with `golinks_pending_query` carrying the parameter so "Did you mean?" preserves `%s` substitution. (Pinned in Task 2.)
- **Unauthenticated `GET /?action=search&q=docs` in both SingleUser and OIDC modes:** Must redirect to login with `next` preserving `/?action=search&q=docs`. (Pinned in Task 2.)

---

### Task 1: Full-Origin Discovery Link & `action=search` XML Template in `src/opensearch.rs`

**Files:**
- Modify: `src/opensearch.rs:79-125,213-250`

**Interfaces:**
- Produces:
  - `opensearch::render_opensearch_xml(origin: &str, favicon_content_type: &str, access_secret: Option<&str>) -> String` (emits `template="{escaped_origin}/?action=search&amp;q={searchTerms}"`)
  - `opensearch::inject_opensearch_discovery_url(html: &str, origin: &str, access_secret: Option<&str>) -> String`

- [ ] **Step 1: Update/add failing unit tests in `src/opensearch.rs`**

- Update `render_opensearch_xml_includes_urls_and_escapes_special_chars` to assert `template="https://go.example.com/?action=search&amp;q={searchTerms}"`.
- Replace `inject_opensearch_access_secret_rewrites_discovery_link_href` with `inject_opensearch_discovery_url_rewrites_with_full_origin_and_optional_secret` testing:
  - `None` secret with `"https://go.example.com/"` → `href="https://go.example.com/?action=opensearch"`.
  - `Some("abc123def456")` → `href="https://go.example.com/?action=opensearch&amp;s=abc123def456"`.

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test opensearch::`
Expected: FAIL (`inject_opensearch_discovery_url` not defined / XML template mismatch).

- [ ] **Step 3: Implement `render_opensearch_xml` update and `inject_opensearch_discovery_url` in `src/opensearch.rs`**

- Update `<Url type="text/html" ...>` template in `render_opensearch_xml` to `{escaped_origin}/?action=search&amp;q={{searchTerms}}`.
- Replace `inject_opensearch_access_secret` with `inject_opensearch_discovery_url(html, origin, access_secret)` trimming trailing `/` from `origin`, XML-escaping both `origin` and optional `access_secret`.
- Temporarily update the single caller in `src/main.rs` so the crate compiles cleanly for Task 1's test run.

- [ ] **Step 4: Run tests to verify pass**

Run: `cargo test opensearch::`
Expected: PASS with zero warnings.

- [ ] **Step 5: Commit**

```bash
git add src/opensearch.rs src/main.rs
git commit -m "feat(opensearch): use full origin in discovery link and action=search in XML template"
```

---

### Task 2: Wire Full-Origin `<link>` on `GET /` and `GET /?action=search&q=...` in `src/main.rs`

**Files:**
- Modify: `src/main.rs:500-560,840-1040` (and integration tests in `src/main.rs`)

**Interfaces:**
- Consumes:
  - `opensearch::inject_opensearch_discovery_url`, `opensearch::render_opensearch_xml` (Task 1)
- Produces:
  - `GET /` (authenticated and unauthenticated) emits full-origin `<link rel="search" ...>`
  - `GET /?action=search&q=<query>` resolves links, `%s`, static-link parameter fallback, and miss-to-edit identically to `/<keyword>`

- [ ] **Step 1: Add/update failing integration tests in `src/main.rs`**

- Update `opensearch_xml_infers_proxy_origin_and_respects_public_url_override` to assert `template="https://go.example.com/?action=search&amp;q={searchTerms}"` and `template="https://override.example.com/?action=search&amp;q={searchTerms}"`.
- Update `root_html_injects_access_secret_only_when_authenticated` to pass `X-Forwarded-Proto: https` + `X-Forwarded-Host: go.example.com` and assert:
  - Unauthenticated `GET /` has `href="https://go.example.com/?action=opensearch"` (no `&amp;s=`).
  - Authenticated `GET /` has `href="https://go.example.com/?action=opensearch&amp;s=<secret>"`.
- Add `action_search_handles_auth_links_params_special_chars_fallback_and_edit` testing:
  - Unauthenticated single-user `GET /?action=search&q=docs` → `302` to `/?next=%2F%3Faction%3Dsearch%26q%3Ddocs`.
  - Unauthenticated OIDC `GET /?action=search&q=docs` → `302` to OIDC authorize URL.
  - Authenticated empty/whitespace `GET /?action=search&q=%20%20` → `302` to `/`.
  - Authenticated `GET /?action=search&q=docs` → `302` to `https://docs.example.com`.
  - Authenticated `GET /?action=search&q=google+rust+%26+axum%3Fv%3D1%25` → `302` to `https://www.google.com/search?q=rust+%26+axum%3Fv%3D1%25` (no double-decoding of `%`).
  - Authenticated `GET /?action=search&q=docs+how+to` with `fallbackSearchUrl` → `302` to `https://search.example.com/?q=docs+how+to`; `q=docs+` (trailing space) → `302` to `https://docs.example.com`; without `fallbackSearchUrl` → `302` to `https://docs.example.com`.
  - Authenticated miss `GET /?action=search&q=unknown+arg` without `fallbackSearchUrl` → `302` to `/#/edit/unknown` with `golinks_pending_query` cookie; with `fallbackSearchUrl` → `302` to `https://search.example.com/?q=unknown+arg`.

- [ ] **Step 2: Run new tests to verify they fail**

Run: `cargo test -- action_search_ root_html_injects_access_secret opensearch_xml_infers_proxy_origin`
Expected: FAIL.

- [ ] **Step 3: Implement full-origin `GET /`, shared `resolve_and_redirect`, and `Some("search")` in `src/main.rs`**

- Pass `uri: Uri` into `handle_root_get` so `Some("search")` can preserve `uri.path_and_query()` for unauthenticated redirects and verbose logging.
- Extract `redirect_unauthenticated(state, &uri)` and `resolve_and_redirect(state, user, refreshed_cookie, full_path, decoded_full_input, link_key, decoded_rest, rest_raw_for_cookie)` shared between `handle_redirect` and `Some("search")`.
- On `GET /` (both OIDC and SingleUser, authenticated and unauthenticated), resolve `origin` via `opensearch::resolve_public_origin` and call `opensearch::inject_opensearch_discovery_url`.

- [ ] **Step 4: Run full Rust build & test suite**

Run: `cargo build && cargo test`
Expected: PASS with zero compiler warnings.

- [ ] **Step 5: Commit**

```bash
git add src/main.rs
git commit -m "feat(api): add GET /?action=search and full-origin OpenSearch discovery link"
```

---

### Task 3: Documentation Update (`AGENTS.md`, `MEMORY.md`, `README.md`)

**Files:**
- Modify: `AGENTS.md`
- Modify: `MEMORY.md`
- Modify: `README.md`

- [ ] **Step 1: Update `AGENTS.md`, `MEMORY.md`, and `README.md`**

- Document `GET /?action=search&q=...`, full-origin `<link rel="search">` rewriting on `GET /`, and the updated OpenSearch XML `<Url type="text/html">` template (`{origin}/?action=search&q={searchTerms}`).

- [ ] **Step 2: Run final verification**

Run: `cargo build && cargo test`
Expected: PASS with zero warnings.

- [ ] **Step 3: Commit**

```bash
git add AGENTS.md MEMORY.md README.md
git commit -m "docs: document GET /?action=search and full-origin OpenSearch discovery link"
```
