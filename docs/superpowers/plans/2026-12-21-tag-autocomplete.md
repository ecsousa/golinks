# Tag Autocomplete on Link Edit Page Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add client-side tag autocomplete to the Tags field on the link edit page using the user's already-loaded tag list.

**Architecture:** Extract tag suggestion filtering, ranking, highlight-index movement, and tag-text committing into a dependency-free JS module (`frontend/src/tagAutocomplete.js`) tested with Node's built-in test runner. Pass the user's existing `tags` list from `App.jsx` into `EditLink.jsx` as `allTags`, render an ARIA combobox/listbox dropdown below `.tag-input-box` with keyboard (`ArrowDown`/`ArrowUp`/`Tab`/`Enter`/`Space`/`Escape`) and mouse support, and style it with existing CSS custom properties in `frontend/src/styles.css`.

**Tech Stack:** React 18, Vite (`vite-plugin-singlefile`), vanilla CSS with custom properties, Node built-in `node:test` runner.

**Spec:** [2026-12-21-tag-autocomplete-design.md](../specs/2026-12-21-tag-autocomplete-design.md)

## Global Constraints

- Frontend-only change inside `frontend/src/`; no backend or database changes and no third-party UI dependencies.
- Every new `.js` / `.jsx` file must start with `// SPDX-License-Identifier: AGPL-3.0-or-later`.
- Must compile cleanly into `frontend/dist/index.html` via `npm --prefix frontend run build`.
- Use existing CSS custom properties (`--bg`, `--surface`, `--border`, `--text`, `--muted`, `--primary`, `--hover`) so light and dark themes work automatically.
- Keep unit tests in `frontend/src/*.test.js` runnable via `node --test frontend/src/*.test.js`.

## Review Focus

1. **Case-insensitive matching & exclusion:** Typing `DOC` when `allTags` has `['docs', 'work']` and `selectedTags` has `['Work']` must match `docs` and exclude `work`.
2. **Whitespace-only and padded queries:** Typing `'   '` must return `[]` (no dropdown); typing `' doc'` must match as `'doc'`.
3. **Malformed/duplicate `allTags`:** Duplicate entries or `null`/`undefined` for `allTags` or `selectedTags` must return deduplicated results without throwing.
4. **Highlight reset when list narrows:** When the filtered suggestion list shrinks (e.g., user arrows to index 3 then types another letter leaving 1 match), the active highlight must reset to `0` (first match), never out of bounds.
5. **Escape dismissal vs. resumed typing & route changes:** Pressing `Escape` hides the dropdown while keeping typed text so `Tab`/`Enter` revert to default behavior; typing another character reopens it; navigating between `/edit` and `/edit/:keyword` resets both `dismissed` and `activeIndex`.

---

### Task 1: Tag Autocomplete Helper & Unit Tests

**Files:**
- Create: `frontend/src/tagAutocomplete.js`
- Create: `frontend/src/tagAutocomplete.test.js`

**Interfaces:**
- Consumes: none
- Produces (from `frontend/src/tagAutocomplete.js`):
  - `commitTagText(rawText: string, currentTags: string[]): string[]` — splits `rawText` on whitespace, lowercases/trims each word, appends non-empty words not already in `currentTags`, returns a new array (or `currentTags` unchanged when no words).
  - `filterTagSuggestions(query: string, allTags: string[], selectedTags: string[]): string[]` — returns matching tags from `allTags` excluding `selectedTags` (case-insensitive), with prefix matches before non-prefix substring matches and alphabetical (`localeCompare`) order within each group. Returns `[]` when `query.trim()` is empty.
  - `moveHighlightIndex(currentIndex: number, delta: number, count: number): number` — moves `currentIndex` by `delta` modulo `count` (wrapping in both directions); returns `-1` when `count <= 0`.

- [ ] **Step 1: Write the failing unit tests in `frontend/src/tagAutocomplete.test.js`**

Start the file with `// SPDX-License-Identifier: AGPL-3.0-or-later` and write tests using `node:test` and `node:assert/strict`:

```js
// SPDX-License-Identifier: AGPL-3.0-or-later

import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import {
  commitTagText,
  filterTagSuggestions,
  moveHighlightIndex,
} from './tagAutocomplete.js';

describe('filterTagSuggestions', () => {
  it('returns empty array for empty or whitespace-only query', () => {
    assert.deepEqual(filterTagSuggestions('', ['docs', 'work'], []), []);
    assert.deepEqual(filterTagSuggestions('   ', ['docs', 'work'], []), []);
  });

  it('ranks prefix matches before substring matches, alphabetically within each group', () => {
    const all = ['my-docs', 'docker', 'docs', 'api-docs', 'work'];
    assert.deepEqual(filterTagSuggestions('doc', all, []), [
      'docker',
      'docs',
      'api-docs',
      'my-docs',
    ]);
  });

  it('matches and excludes selected tags case-insensitively and trims query', () => {
    const all = ['Docs', 'Docker', 'Work', 'my-docs'];
    assert.deepEqual(filterTagSuggestions('  DOC ', all, ['docs']), [
      'Docker',
      'my-docs',
    ]);
  });

  it('deduplicates tags and handles missing arrays safely', () => {
    assert.deepEqual(
      filterTagSuggestions('d', ['docs', 'docs', 'dev'], undefined),
      ['dev', 'docs']
    );
    assert.deepEqual(filterTagSuggestions('d', null, null), []);
  });
});

describe('moveHighlightIndex', () => {
  it('wraps forward and backward across suggestion bounds', () => {
    assert.equal(moveHighlightIndex(0, 1, 3), 1);
    assert.equal(moveHighlightIndex(2, 1, 3), 0);
    assert.equal(moveHighlightIndex(0, -1, 3), 2);
    assert.equal(moveHighlightIndex(0, 1, 1), 0);
  });

  it('returns -1 when count is zero or negative', () => {
    assert.equal(moveHighlightIndex(0, 1, 0), -1);
    assert.equal(moveHighlightIndex(0, -1, -2), -1);
  });
});

describe('commitTagText', () => {
  it('splits whitespace, normalizes to lowercase, and skips duplicates', () => {
    assert.deepEqual(commitTagText('  Work  DOCS work ', ['work']), [
      'work',
      'docs',
    ]);
  });

  it('returns currentTags reference unchanged when rawText has no words', () => {
    const current = ['work'];
    assert.equal(commitTagText('   ', current), current);
  });
});
```

- [ ] **Step 2: Run the test to verify it fails**

Run: `node --test frontend/src/tagAutocomplete.test.js`
Expected: FAIL with `ERR_MODULE_NOT_FOUND` for `./tagAutocomplete.js`.

- [ ] **Step 3: Implement `frontend/src/tagAutocomplete.js`**

Create `frontend/src/tagAutocomplete.js` starting with `// SPDX-License-Identifier: AGPL-3.0-or-later`, exporting `commitTagText`, `filterTagSuggestions`, and `moveHighlightIndex`.
- `filterTagSuggestions`: normalize `selectedTags` into a lowercase `Set`, iterate `allTags` deduplicating by lowercase value, partition into `prefixMatches` (`lower.startsWith(needle)`) and `substringMatches` (`lower.includes(needle)`), sort each with `(a, b) => a.toLowerCase().localeCompare(b.toLowerCase())`, and concatenate.
- `moveHighlightIndex`: if `count <= 0` return `-1`; otherwise normalize `start = currentIndex >= 0 && currentIndex < count ? currentIndex : 0` and return `((start + delta) % count + count) % count`.

- [ ] **Step 4: Run all frontend unit tests to verify they pass**

Run: `node --test frontend/src/*.test.js`
Expected: All suites pass (0 failures).

- [ ] **Step 5: Commit Task 1**

```bash
git add -- frontend/src/tagAutocomplete.js frontend/src/tagAutocomplete.test.js
git commit -m "feat(frontend): add tag autocomplete helper and unit tests" -- frontend/src/tagAutocomplete.js frontend/src/tagAutocomplete.test.js
```

---

### Task 2: Link Edit Page Combobox UI, Wiring & Styling

**Files:**
- Modify: `frontend/src/App.jsx`
- Modify: `frontend/src/components/EditLink.jsx`
- Modify: `frontend/src/styles.css`

**Interfaces:**
- Consumes (from Task 1 `frontend/src/tagAutocomplete.js`):
  - `commitTagText(rawText, currentTags)`
  - `filterTagSuggestions(query, allTags, selectedTags)`
  - `moveHighlightIndex(currentIndex, delta, count)`
- Produces:
  - `EditLink({ links, allTags = [], onDataUpdated, onUnauthorized })` in `frontend/src/components/EditLink.jsx`

- [ ] **Step 1: Pass `allTags={tags}` to both `<EditLink>` routes in `frontend/src/App.jsx`**

In `frontend/src/App.jsx`, add `allTags={tags}` to both the `/edit` and `/edit/:keyword` `<EditLink ... />` elements.

- [ ] **Step 2: Integrate tag autocomplete combobox in `frontend/src/components/EditLink.jsx`**

1. Import `{ commitTagText, filterTagSuggestions, moveHighlightIndex }` from `'../tagAutocomplete.js'` and remove the duplicate local `commitTagText` definition.
2. Update signature to `export default function EditLink({ links, allTags = [], onDataUpdated, onUnauthorized })`.
3. Add state:
   - `const [activeSuggestionIndex, setActiveSuggestionIndex] = useState(0);`
   - `const [dropdownDismissed, setDropdownDismissed] = useState(false);`
   - `const optionRefs = useRef([]);`
4. Derive suggestions via `useMemo`:
   - `tagSuggestions = filterTagSuggestions(tagInput, allTags, tags)`
   - `showTagSuggestions = !busy && !dropdownDismissed && tagSuggestions.length > 0`
   - Clamp/reset `activeSuggestionIndex` to `0` whenever `tagSuggestions` changes (or `routeKeyword`/`existingEntry` changes), and reset `dropdownDismissed` to `false` on route change (`routeKeyword`/`existingEntry`) and whenever `handleTagInputChange` runs.
   - Scroll the active option into view (`optionRefs.current[activeSuggestionIndex]?.scrollIntoView({ block: 'nearest' })`) in a `useEffect` when `showTagSuggestions` is true.
5. Add `selectTagSuggestion(tag)`:
   - Calls `setTags((prev) => commitTagText(tag, prev))`, clears `tagInput` to `''`, resets `activeSuggestionIndex` to `0` and `dropdownDismissed` to `false`, and focuses `tagInputRef.current`.
6. Update `handleTagKeyDown(e)`:
   - When `showTagSuggestions` is true:
     - `ArrowDown`: `e.preventDefault()`; `setActiveSuggestionIndex((idx) => moveHighlightIndex(idx, 1, tagSuggestions.length))`.
     - `ArrowUp`: `e.preventDefault()`; `setActiveSuggestionIndex((idx) => moveHighlightIndex(idx, -1, tagSuggestions.length))`.
     - `Enter` or `Tab`: `e.preventDefault()`; call `selectTagSuggestion(tagSuggestions[activeSuggestionIndex] ?? tagSuggestions[0])`.
     - `Escape`: `e.preventDefault()`; `setDropdownDismissed(true)`.
   - Otherwise (dropdown not shown): preserve existing behavior (`Tab` with non-empty `tagInput` commits literal `tagInput`; `Backspace` on empty `tagInput` removes last tag chip; `Enter` submits the form as before).
7. Keep `handleTagInputChange` (Space commits literal text and resets `dropdownDismissed` to `false`), `handleTagBlur` (closes dropdown by resetting `dropdownDismissed` to `false` and commits any non-empty `tagInput`), and `handleAddTagClick` (commits literal `tagInput` and keeps focus).
8. Render `.tag-input-box` inside a `<div className="tag-input-container">` wrapper alongside the `Add` button in `.tag-input-row`:
   - Add combobox ARIA attributes to `#link-tags` input: `role="combobox"`, `aria-autocomplete="list"`, `aria-expanded={showTagSuggestions}`, `aria-controls="tag-suggestions-listbox"`, `aria-activedescendant={showTagSuggestions ? `tag-suggestion-${activeSuggestionIndex}` : undefined}`, `autoComplete="off"`.
   - When `showTagSuggestions` is true, render `<ul id="tag-suggestions-listbox" role="listbox" className="tag-suggestions-dropdown">` with `<li id={`tag-suggestion-${index}`} role="option" aria-selected={index === activeSuggestionIndex} className={...}>` items using `onMouseDown={(e) => { e.preventDefault(); selectTagSuggestion(tag); }}` and `onMouseEnter={() => setActiveSuggestionIndex(index)}`.
9. Update the hint text under the Tags field to:
   `Separate tags with spaces, pick a suggestion with Enter/Tab, leave the box, or click Add.`

- [ ] **Step 3: Style the autocomplete dropdown in `frontend/src/styles.css`**

Add styles using existing CSS custom properties:
- `.tag-input-container` — `position: relative; flex: 1; min-width: 0;`
- `.tag-suggestions-dropdown` — `position: absolute; top: calc(100% + 4px); left: 0; right: 0; z-index: 50; margin: 0; padding: 0.25rem; list-style: none; max-height: 200px; overflow-y: auto; background: var(--surface); border: 1px solid var(--border); border-radius: 8px; box-shadow: 0 8px 20px rgba(0, 0, 0, 0.14);`
- `.tag-suggestion-option` — `padding: 0.45rem 0.65rem; font-size: 0.9rem; border-radius: 6px; cursor: pointer; color: var(--text);`
- `.tag-suggestion-option.active` — `background: var(--primary); color: #fff;`

- [ ] **Step 4: Run unit tests and production frontend build**

Run: `node --test frontend/src/*.test.js && npm --prefix frontend run build`
Expected: All unit tests pass and Vite builds `frontend/dist/index.html` with zero errors.

- [ ] **Step 5: Commit Task 2**

```bash
git add -- frontend/src/App.jsx frontend/src/components/EditLink.jsx frontend/src/styles.css
git commit -m "feat(frontend): add tag autocomplete dropdown to link edit page" -- frontend/src/App.jsx frontend/src/components/EditLink.jsx frontend/src/styles.css
```
