# Tag Autocomplete on Link Edit Page — Design

## Intent & Why

Add client-side tag autocomplete to the Tags field on the link edit page so users can reuse existing tags faster and avoid accidental typos or near-duplicate tags (e.g., `doc` vs `docs`).

## Goals, Non-Goals & Anti-Goals

- **Goals:** Show matching existing tags as the user types in the Tags field, allow fast one-key acceptance of the top match, and keep creating brand-new tags effortless.
- **Non-Goals:** Changing backend APIs, database schema, or tag management/filtering on the main link list page; showing suggestions when the input is empty.
- **Anti-Goals:** Breaking existing Space/blur/Add tag-commit flows or Backspace chip removal; trapping the user into only existing tags; adding third-party UI dependencies.

## Constraints

- Frontend-only change inside `frontend/src/` that compiles cleanly into the single-file bundle (`frontend/dist/index.html`) via `npm --prefix frontend run build`.
- New `.js`/`.jsx` files must include `// SPDX-License-Identifier: AGPL-3.0-or-later`.
- Use existing CSS custom properties so light and dark themes work automatically.
- Keep pure logic unit-tested with Node's built-in `node --test` runner (matching `filterState.test.js`, `openUrl.test.js`, and `postLogin.test.js`).

## Approaches

- **Selected — Client-side combobox with pure helper module:** Pass the already-loaded `tags` list from `App` to `EditLink`, filter/rank candidates in a unit-tested helper (`frontend/src/tagAutocomplete.js`), and render a custom ARIA combobox dropdown below `.tag-input-box`. Zero network latency, full keyboard/styling control, no new dependencies.
- **Rejected — Native `<datalist>`:** Cannot auto-highlight the first match for `Tab`/`Enter` acceptance, lacks consistent cross-browser ranking control, and ignores dark/light theme styling.
- **Rejected — New backend endpoint (`/a/suggestTags`):** Unnecessary latency and API surface since `getLinks()` already loads all user tags on startup and after every mutation.
- **Rejected — Third-party combobox library:** Adds dependency and bundle weight for a small UI component in a zero-UI-library single-file frontend.

## Decided Behavior

- **Trigger:** Suggestions appear only after the user types at least 1 non-whitespace character (not on empty focus).
- **Filtering & Ranking:** Case-insensitive match against existing user tags, excluding tags already added to the current link. Prefix matches rank ahead of non-prefix substring matches; alphabetical within each group.
- **Auto-Highlight & Keyboard:**
  - The first matching suggestion is highlighted automatically whenever matches are visible.
  - `ArrowDown` / `ArrowUp` move the highlight (wrapping around).
  - `Tab` or `Enter` when the dropdown is open with a highlighted suggestion accepts that suggestion, clears the input, and keeps focus in the input (preventing form submit on `Enter` and focus-move on `Tab`).
  - `Space` or clicking `Add` commits the literal typed text (so new tags that prefix an existing tag can still be created).
  - `Escape` dismisses the dropdown (keeping the typed text so `Tab`/`Enter` revert to normal behavior until the user types again).
  - `Backspace` on an empty input still removes the last tag chip.
- **Mouse & Blur:** Clicking a suggestion (`onMouseDown` with `preventDefault()` so blur doesn't fire first) adds that tag, clears the input, and keeps focus in the input. Blurring the input closes the dropdown and commits any non-empty typed text (preserving current behavior).

## Left to the Builder

- Exact dropdown styling (max-height, scroll behavior, highlight colors, shadow/border radius) using existing theme variables in `frontend/src/styles.css`.
- Exact ARIA attributes (`role="combobox"`, `aria-expanded`, `aria-controls`, `aria-activedescendant`, `role="listbox"`, `role="option"`) and scroll-into-view behavior when arrowing through a long list.
- Updating the hint text under the Tags field if helpful to mention autocomplete.
