# Prefix-Based Routing Migration Design

## Intent & Why

Previously, all API, search, and OpenSearch endpoints were multiplexed onto `/` via `/?action=<...>` solely so top-level `/<keyword>` paths remained reserved for go-links. Link opening and browser integration now use query-based search (`q={searchTerms}`), and future work will add unauthenticated public/short links. Dropping `/?action=...` in favor of compact 1-character path prefixes (`/a/*`, `/g`, `/o`, `/s`) removes the query-dispatch workaround while keeping the root URL namespace minimal for future public links.

## Goals, Non-Goals, Anti-Goals

- **Goals:**
  - Replace all `/?action=...` endpoints with explicit Axum routes under `/a/*`, `/g`, `/o`, and `/s`.
  - Remove root `/<keyword>` go-link redirects; all go-link resolution goes through `GET /g?q={searchTerms}`.
  - Keep `GET /` (single-file UI HTML + OIDC callback), `GET /favicon.ico`, and `GET /favicon.png` intact.
  - Handle unmatched paths via an auth-aware fallback (`404` when authenticated, OIDC redirect when unauthenticated in OIDC mode, `401` when unauthenticated in single-user mode).
  - Update frontend API/navigation callers, Vite dev proxy, OpenSearch XML/discovery URLs, tests, and docs (`AGENTS.md`, `MEMORY.md`, `README.md`).
- **Non-Goals:**
  - Implementing public/unauthenticated short links (future work).
  - Keeping backwards-compatible aliases for `/?action=...` or `/<keyword>`.
  - Changing database schema, authentication cookies/JWTs, or link keyword validation rules.
- **Anti-Goals:**
  - Leaking route existence or unauthenticated data on unknown paths.
  - Breaking existing `GOLINKS_OIDC_REDIRECT_URI` deployments pointing to `/`.

## Constraints

- Security headers (`Referrer-Policy: no-referrer`, `X-Content-Type-Options: nosniff`, `Cache-Control: no-store` except favicons) remain on all responses.
- Sliding-window `golinks_auth` cookie refresh continues on authenticated responses (including authenticated `404` fallback responses).
- `access_secret` (`s` query param) remains strictly scoped to `/o` and `/s` (never accepted on `/a/*`, `/g`, or fallback).
- Single-file frontend bundle served only at `GET /` with `HashRouter`.

## Approaches Considered

1. **Idiomatic Axum route table + nested `/a` router + dedicated fallback (Chosen):** Register `/`, `/favicon.ico`, `/favicon.png`, `/g`, `/o`, `/s` on the root router, nest JSON API handlers under `/a`, and attach a `.fallback(handle_fallback)` handler. Gives typed per-route query/body extractors, proper `405 Method Not Allowed` on wrong verbs, and a clean extension point for future public-link routes/lookups.
2. **Dynamic `/a/{action}` dispatcher:** Smaller initial diff in `src/main.rs`, but retains untyped query parsing and loses per-route HTTP method enforcement.

## Decided Design

### Route Table (`src/main.rs`)

| Method & Path | Behavior | Auth |
|---|---|---|
| `GET /` | Serve UI HTML (with rewritten OpenSearch `<link href="{origin}/o[?s=...]">`); handle OIDC callback (`?code=...&state=...` / `?error=...`) and `?next=...` in OIDC mode | Single-user: optional (enables `s` injection & cookie refresh); OIDC: required (redirects to IdP) |
| `GET /favicon.ico`, `GET /favicon.png` | Embedded static favicons (`Cache-Control: public, max-age=86400`) | None |
| `GET /g?q=<query>` | Resolve go-link (`resolve_and_redirect`); empty/whitespace `q` redirects to `/` | Session required (unauthenticated → `/?next=...` or OIDC redirect) |
| `GET /o[?s=<secret>]` | OpenSearch description XML pointing to `{origin}/g?q={searchTerms}` and `{origin}/s?q={searchTerms}[&amp;s=...]` | Optional (`s` or session cookie) |
| `GET /s?q=<query>[&s=<secret>]` | OpenSearch suggestions JSON (`application/x-suggestions+json`) | Optional (`s` or session cookie; empty list if unauthenticated) |
| `GET /a/getLinks` | List links & tags | Session required (`401` JSON) |
| `GET /a/suggestLinks?keyword=<kw>` | Similar-link suggestions | Session required (`401` JSON) |
| `GET /a/getConfig` | Get user config | Session required (`401` JSON) |
| `POST /a/login` | Single-user secret login (`403` in OIDC mode) | None |
| `POST /a/saveLink` | Create/update/rename link | Session required (`401` JSON) |
| `POST /a/deleteLink` | Delete link | Session required (`401` JSON) |
| `POST /a/saveConfig` | Save user config | Session required (`401` JSON) |
| Fallback (any unmatched path) | Authenticated → `404 Not Found` (with refreshed cookie); Unauthenticated + OIDC → `302` to OIDC login (preserving `next` so post-login hits `404`); Unauthenticated + single-user → `401 Unauthorized` | Auth-gated |

### Frontend & OpenSearch Updates

- `src/opensearch.rs`:
  - `render_opensearch_xml` templates use `{escaped_origin}/g?q={searchTerms}` and `{escaped_origin}/s?q={searchTerms}{secret_suffix}`.
  - `inject_opensearch_discovery_url` replaces `href="/o"` with `href="{escaped_origin}/o"` or `href="{escaped_origin}/o?s={escaped_secret}"` (note `?s=` instead of `&amp;s=`).
- `src/main.rs`: `FALLBACK_UI_HTML` uses `href="/o"`. Remove `handle_redirect` and `split_link_and_rest` (no longer used once `/<keyword>` is removed).
- `frontend/vite.config.js`: OpenSearch `<link>` uses `href: '/o'`; dev proxy forwards `/a`, `/g`, `/o`, `/s` (instead of checking `action=`).
- `frontend/src/api.js`: Update all 7 fetch URLs to `/a/*`.
- `frontend/src/openUrl.js`: Return `/g?q=${encodeURIComponent(query)}`.
- `frontend/src/components/EditLink.jsx`: Update `handleSuggestionClick` to navigate via `buildOpenSearchUrl(suggestedKey, decodedPendingRest)` (`/g?q=...`) instead of `/${encodedKey}`.

## Left to the Builder

- Exact query extractor struct definitions in `src/main.rs` (`RootQuery`, `SearchQuery`, `SuggestQuery`, `OpenSearchQuery`, `OpenSearchSuggestQuery`).
- Exact response body for `404` / `401` on the fallback route (consistent with existing plain/JSON conventions).
- Updating all Rust integration tests, OpenSearch unit tests, frontend unit tests, and documentation (`AGENTS.md`, `MEMORY.md`, `README.md`).
