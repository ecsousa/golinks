# Align OpenSearch XML & Favicon Delivery with `udm14` Design

## Intent & Why

On Brave Android, `udm14` registers and selects cleanly from **Recently visited** with an icon, whereas `golinks` appears without an icon and either closes Settings without saving or crashes when tapped. Aligning `golinks`'s OpenSearch XML structure, 512×512 PNG icon dimensions, and favicon caching headers with `udm14` eliminates the remaining differences between the two descriptors.

## Goals

- Match `udm14`'s exact OpenSearch XML structure in `src/opensearch.rs`:
  - Remove `method="get"` from both `<Url>` tags.
  - Add `<Query role="example" searchTerms="docs" />` between `<Image>` and `<Url>`.
  - Emit `<Image width="512" height="512" type="image/png">{origin}/favicon.png</Image>`.
  - Match `udm14`'s unindented element layout inside `<OpenSearchDescription>`.
- Upscale/render `assets/favicon.png` to `512×512` RGBA PNG so its actual dimensions match `<Image width="512" height="512">`.
- Allow browser caching (`Cache-Control: public, max-age=86400`) on `/favicon.ico` and `/favicon.png` (explicitly approved exception to the global `no-store` header) while keeping `Cache-Control: no-store`, `Referrer-Policy: no-referrer`, and `X-Content-Type-Options: nosniff` on all other responses (and keeping `Referrer-Policy: no-referrer` + `X-Content-Type-Options: nosniff` on the favicon routes too).

## Non-Goals & Anti-Goals

- **Non-goal:** Changing `Cache-Control: no-store` on `/`, `/?action=opensearch`, `/?action=opensearchSuggest`, API endpoints, or redirects.
- **Anti-goal:** Removing `/favicon.ico` or requiring auth on either favicon route.

## Constraints

- **Security headers:** `/favicon.ico` and `/favicon.png` return `Cache-Control: public, max-age=86400`, `Referrer-Policy: no-referrer`, and `X-Content-Type-Options: nosniff`. Every other response keeps `Cache-Control: no-store`, `Referrer-Policy: no-referrer`, and `X-Content-Type-Options: nosniff`.
- **Zero warnings:** `cargo build` and `cargo test` must pass with zero compiler warnings.

## Approaches Considered

1. **Direct XML + 512×512 PNG + favicon-only `Cache-Control` override (Picked):**
   - Keeps `add_security_headers` as the single global default (`Cache-Control: no-store`) and only preserves an explicit `Cache-Control` header already set by the favicon handlers (`entry(CACHE_CONTROL).or_insert(...)`), avoiding any path-matching fragility in middleware.
2. **Path-based `if` check in `add_security_headers` middleware (Rejected):**
   - Duplicating route names in middleware is more brittle than letting the two favicon handlers set `Cache-Control: public, max-age=86400` and having the middleware default missing `Cache-Control` to `no-store`.

## Decided Behavior

1. **`assets/favicon.png`:** 512×512 8-bit RGBA PNG generated from the existing 64×64 `assets/favicon.png` (using clean bicubic/Lanczos upscaling via `sips` / Python so it stays crisp and small).
2. **`src/opensearch.rs`:** `render_opensearch_xml` outputs:
   ```xml
   <?xml version="1.0" encoding="UTF-8"?>
   <OpenSearchDescription xmlns="http://a9.com/-/spec/opensearch/1.1/">
   <ShortName>Golinks</ShortName>
   <Description>Search your go-links</Description>
   <InputEncoding>UTF-8</InputEncoding>
   <Image width="512" height="512" type="image/png">{escaped_origin}/favicon.png</Image>
   <Query role="example" searchTerms="docs" />
   <Url type="text/html" template="{escaped_origin}/?action=search&amp;q={searchTerms}"/>
   <Url type="application/x-suggestions+json" template="{escaped_origin}/?action=opensearchSuggest&amp;q={searchTerms}{secret_suffix}"/>
   </OpenSearchDescription>
   ```
3. **`src/main.rs`:**
   - `handle_favicon_ico` and `handle_favicon_png` set `Cache-Control: public, max-age=86400`.
   - `add_security_headers` sets `Referrer-Policy: no-referrer`, `X-Content-Type-Options: nosniff`, and inserts `Cache-Control: no-store` only if `Cache-Control` is not already present.
4. **Docs:** Update `AGENTS.md` and `MEMORY.md` to reflect the 512×512 PNG icon, the `Cache-Control: public, max-age=86400` exception on `/favicon.ico` and `/favicon.png`, and the updated OpenSearch XML format.
