# Preserve Search & Tag Filters Across Link Edits

## Intent & Why
When filtering links in the list view (via the search box, tag pills, or the `uncategorized` pill), clicking into a link to edit it and returning via **Save** or **Cancel** (as well as **Delete**, **New**, or browser Back) should preserve the active filter criteria instead of resetting the list to unfiltered.

## Goals, Non-Goals, Anti-Goals
- **Goals:**
  - Preserve search text (`query`), selected tags (`selectedTags`), and `uncategorized` (`uncategorizedSelected`) across navigation between `/` and `/edit` / `/edit/:keyword`.
  - Automatically reconcile filter state when an edit or delete changes the available tags or uncategorized eligibility (e.g., drop a selected tag if it was pruned by the backend; clear `uncategorized` if all links become tagged or all untagged).
- **Non-Goals:**
  - Persisting filters across full page reloads or browser tabs.
  - Bookmarkable/shareable filter URLs.
  - Backend or API changes.
- **Anti-Goals:**
  - Cluttering the hash URL with query parameters on every keystroke.
  - Leaving stale/deleted tags stuck active in the filter state after a save or delete.

## Constraints
- Preserve all architectural invariants in `AGENTS.md`: React SPA on `GET /` with `HashRouter`, single-file Vite bundle (`npm --prefix frontend run build`), no new top-level paths.
- Update `MEMORY.md` to document the preserved filter behavior.

## Approaches
1. **Lift filter state into `App.jsx` (Selected):** Store `query`, `selectedTags`, and `uncategorizedSelected` in `App` above `<Routes>` and pass values/setters into `LinkList`. Survives Save, Cancel, Delete, New, and browser Back/Forward; resets cleanly on page reload; keeps URLs clean with minimal code.
2. **Hash URL query params (`/#/?q=...&tag=...`):** Also survives reloads and supports bookmarking, but adds URL noise while typing and requires plumbing return-URL state through `EditLink`. Not chosen because reload/bookmark persistence is not needed.
3. **`sessionStorage` persistence:** Survives reloads in the same tab without URL noise, but makes filters unexpectedly sticky across refreshes. Not chosen.

## Decided Design
- Lift `query`, `selectedTags`, and `uncategorizedSelected` state from `frontend/src/components/LinkList.jsx` up to `frontend/src/App.jsx` (above `<Routes>`), and pass them (plus their setters or a small filter-state prop object) to `LinkList`.
- Keep the existing reconciliation behavior when `links` or `tags` change:
  - Drop any tag from `selectedTags` that is no longer present in `tags` (e.g., after a tag is removed from the last link using it).
  - Clear `uncategorizedSelected` when `showUncategorized` becomes `false`.
- Reset filters naturally on full page reload (and if the user becomes unauthenticated, reset or let reload handle it — builder's call).

## Left to the Builder
- Exact prop interface between `App.jsx` and `LinkList.jsx` (individual props vs. grouped `filters` / setters).
- Whether to also clear filter state inside `handleUnauthorized` (reasonable clean-up on logout/session expiry).
- Frontend verification (`npm --prefix frontend run build`, plus any lightweight tests if appropriate) and updating `MEMORY.md`.
