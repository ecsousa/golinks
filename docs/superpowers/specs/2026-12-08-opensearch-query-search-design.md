# Full-Origin OpenSearch Link & `action=search` Endpoint Design

## Intent & Why

Brave on Android discovers Golinks under **Recently visited** search engines, but reverts or crashes when selecting it—likely because (1) the `<link rel="search">` tag on `/` uses a relative `href="/?action=opensearch..."` instead of a full origin URL, and/or (2) the OpenSearch `<Url type="text/html">` template places `{searchTerms}` directly in the URL path (`/{searchTerms}`) instead of a query parameter. Switching the discovery link to a full origin URL and adding `GET /?action=search&q={searchTerms}` (while preserving path-based `/<keyword>` redirects) addresses both hypotheses and also handles `?` and `#` inside search queries more cleanly across all browsers.

## Goals

- Emit the full resolved origin (`scheme://host[:port]`) in `<link rel="search" ...>` on both authenticated and unauthenticated `GET /` responses (with `&amp;s=<access_secret>` only when authenticated).
- Add `GET /?action=search&q={searchTerms}` sharing the exact redirect, `%s` substitution, static-link parameter fallback, `golinks_pending_query` cookie, and `-v` verbose logging behavior of `/<keyword>`.
- Update `GET /?action=opensearch` to emit `<Url type="text/html" method="get" template="{origin}/?action=search&amp;q={searchTerms}"/>` for all clients (Brave intentionally spoofs Chrome's `User-Agent` and `Sec-CH-UA` headers, so server-side Brave detection is not possible).
- Preserve all existing path-based `/<keyword>[ <params>]` redirect behavior unchanged.

## Non-Goals & Anti-Goals

- **Non-goal:** Server-side Brave Mobile detection via `User-Agent` / Client Hints (not reliably possible).
- **Anti-goal:** Breaking existing `/<keyword>` redirects or duplicating redirect/fallback logic between path and query-param entry points.
- **Anti-goal:** Leaking `access_secret` on unauthenticated `GET /` responses.

## Constraints

- **No path collisions:** `action=search` lives on `GET /?action=search&q=...`.
- **Same auth contract:** Unauthenticated `GET /?action=search&q=...` redirects to `/?next=...` (single-user) or OIDC provider (OIDC), preserving the full `/?action=search&q=...` path+query as `next`.
- **Zero warnings:** `cargo build` and `cargo test` must pass with zero compiler warnings.

## Approaches Considered

1. **Shared `resolve_and_redirect` helper + origin-qualified discovery link (Picked):**
   - Keeps `/<keyword>` and `/?action=search&q=...` 100% consistent on `%s` encoding, static-link parameter fallback, `golinks_pending_query`, and `-v` logging.
2. **Client-specific XML via `User-Agent` sniffing (Rejected):**
   - Brave spoofs Chrome's exact `User-Agent` and `Sec-CH-UA` headers, making server-side detection impossible.

## Decided Behavior

1. **`src/opensearch.rs`:**
   - Replace `inject_opensearch_access_secret` with `inject_opensearch_discovery_url(html: &str, origin: &str, access_secret: Option<&str>) -> String`, rewriting `href="/?action=opensearch"` to `href="{escaped_origin}/?action=opensearch"` (or with `&amp;s={escaped_secret}` when `Some`).
   - Update `render_opensearch_xml` `<Url type="text/html">` template to `{escaped_origin}/?action=search&amp;q={searchTerms}`.
2. **`src/main.rs`:**
   - On `GET /` (no `action`), resolve `origin` via `opensearch::resolve_public_origin` and apply `inject_opensearch_discovery_url` on both authenticated (with `Some(secret)`) and unauthenticated (with `None`) responses.
   - Add `Some("search")` in `handle_root_get`: authenticate via `authenticate_session` (redirecting unauthenticated callers to `/?next=...` or OIDC with `uri.path_and_query()`), redirect empty/whitespace `q` to `/`, otherwise split `q` on the first space and delegate to shared `resolve_and_redirect`.
   - Keep `handle_redirect` on `/<keyword>` delegating to the same `resolve_and_redirect` helper.
