# Align OpenSearch XML & Favicon Delivery with `udm14` Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Align `golinks`'s OpenSearch XML (`<Image width="512" height="512">`, `<Query role="example" searchTerms="docs" />`, no `method="get"`), 512×512 `assets/favicon.png`, and favicon `Cache-Control: public, max-age=86400` headers with `udm14`.

**Architecture:** Resize `assets/favicon.png` to 512×512 RGBA PNG, update `render_opensearch_xml` in `src/opensearch.rs` to match `udm14`'s exact XML elements and attributes, set `Cache-Control: public, max-age=86400` on `handle_favicon_ico` and `handle_favicon_png`, and change `add_security_headers` to default `Cache-Control: no-store` only when the handler did not set one.

**Tech Stack:** Rust (Axum 0.8), macOS `sips` (PNG resize).

**Spec:** `docs/superpowers/specs/2026-12-08-align-opensearch-with-udm14-design.md`

## Global Constraints

- **Security headers:** `/favicon.ico` and `/favicon.png` return `Cache-Control: public, max-age=86400`, `Referrer-Policy: no-referrer`, and `X-Content-Type-Options: nosniff`; every other response keeps `Cache-Control: no-store`, `Referrer-Policy: no-referrer`, and `X-Content-Type-Options: nosniff`.
- **Zero warnings:** `cargo build` and `cargo test` must pass with zero compiler warnings.

## Review Focus

- **`Cache-Control: no-store` remains enforced on all non-favicon routes** (including `GET /`, `GET /?action=opensearch`, `GET /?action=opensearchSuggest`, API endpoints, and redirects). (Pinned by existing `assert_security_headers` assertions across `src/main.rs`.)
- **512×512 PNG integrity (`IHDR` dimensions = 512×512, valid PNG signature):** Verified in `favicon_endpoints_serve_embedded_ico_and_png_without_auth` by reading the PNG `IHDR` width/height bytes directly. (Pinned in Task 1.)
- **No `method="get"` in emitted OpenSearch XML and `<Query role="example" searchTerms="docs" />` present:** Verified in `src/opensearch.rs` and `src/main.rs` tests. (Pinned in Task 1.)

---

### Task 1: 512×512 `assets/favicon.png`, `udm14`-Aligned XML, Favicon Caching & Docs

**Files:**
- Modify: `assets/favicon.png` (512×512 RGBA PNG)
- Modify: `src/opensearch.rs:82-105,235-265`
- Modify: `src/main.rs:165-185,1180-1205,2445-2500,3450-3495`
- Modify: `AGENTS.md`, `MEMORY.md`

**Interfaces:**
- Produces:
  - `GET /favicon.ico` → `200 OK`, `image/x-icon`, `Cache-Control: public, max-age=86400`, `Referrer-Policy: no-referrer`, `X-Content-Type-Options: nosniff`
  - `GET /favicon.png` → `200 OK`, `image/png` (512×512 RGBA), `Cache-Control: public, max-age=86400`, `Referrer-Policy: no-referrer`, `X-Content-Type-Options: nosniff`
  - `GET /?action=opensearch` → `udm14`-aligned XML (`width="512" height="512"`, `<Query role="example" searchTerms="docs" />`, no `method="get"`), `Cache-Control: no-store`

- [ ] **Step 1: Update failing tests in `src/opensearch.rs` and `src/main.rs`**

- In `src/opensearch.rs`: update `render_opensearch_xml_includes_urls_and_escapes_special_chars` to assert:
  - `<Image width="512" height="512" type="image/png">https://go.example.com/favicon.png</Image>`
  - `<Query role="example" searchTerms="docs" />`
  - `<Url type="text/html" template="https://go.example.com/?action=search&amp;q={searchTerms}"/>`
  - `<Url type="application/x-suggestions+json" template="https://go.example.com/?action=opensearchSuggest&amp;q={searchTerms}"/>`
  - `!xml.contains("method=")`
- In `src/main.rs`:
  - Update `favicon_endpoints_serve_embedded_ico_and_png_without_auth` to assert `Cache-Control: public, max-age=86400`, `Referrer-Policy: no-referrer`, `X-Content-Type-Options: nosniff` on both `/favicon.ico` and `/favicon.png`, and assert the PNG `IHDR` width/height bytes (offsets 16..24) equal `512`×`512`.
  - Update `opensearch_xml_infers_proxy_origin_and_respects_public_url_override` to also assert `<Image width="512" height="512" type="image/png">https://go.example.com/favicon.png</Image>`, `<Query role="example" searchTerms="docs" />`, and `!xml.contains("method=")`.

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test -- favicon opensearch_xml_infers_proxy_origin render_opensearch_xml`
Expected: FAIL.

- [ ] **Step 3: Resize `assets/favicon.png` to 512×512, update `src/opensearch.rs`, `src/main.rs`, and docs**

- Resize `assets/favicon.png` to 512×512 RGBA PNG (`sips -z 512 512 assets/favicon.png`) and verify with `file assets/favicon.png`.
- Update `render_opensearch_xml` in `src/opensearch.rs` to match `udm14`'s exact XML format.
- Update `handle_favicon_ico` and `handle_favicon_png` in `src/main.rs` to include `(header::CACHE_CONTROL, "public, max-age=86400")`, and update `add_security_headers` to use `headers.entry(header::CACHE_CONTROL).or_insert(HeaderValue::from_static("no-store"))`.
- Update `AGENTS.md` and `MEMORY.md` to note the 512×512 PNG and `Cache-Control: public, max-age=86400` on `/favicon.ico` and `/favicon.png`.

- [ ] **Step 4: Run full Rust build & tests**

Run: `cargo build && cargo test`
Expected: PASS with zero compiler warnings.

- [ ] **Step 5: Commit**

```bash
git add assets/favicon.png src/opensearch.rs src/main.rs AGENTS.md MEMORY.md
git commit -m "feat(opensearch): align XML with udm14, use 512x512 favicon.png, and cache favicons"
```
