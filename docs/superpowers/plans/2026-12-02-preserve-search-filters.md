# Preserve Search & Tag Filters Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Preserve the links list search text, selected tag pills, and `uncategorized` filter across navigating to and from the link editor (Save, Cancel, Delete, New, and browser Back).

**Architecture:** Lift the list filter state (`query`, `selectedTags`, `uncategorizedSelected`) from `LinkList.jsx` into `App.jsx` above `<Routes>` so it survives route transitions without polluting the hash URL. Extract pure filter-reconciliation helpers (`hasMixedTagging`, `reconcileFilters`) into `frontend/src/filterState.js` so `App.jsx` reconciles pruned tags and `uncategorized` eligibility immediately when link/tag data updates, and test those helpers with Node's built-in test runner.

**Tech Stack:** React 18, `react-router-dom` (`HashRouter`), Vite + `vite-plugin-singlefile`, Node.js built-in `node:test`.

**Spec:** `docs/superpowers/specs/2026-12-02-preserve-search-filters-design.md`

## Global Constraints

- Preserve all architectural invariants in `AGENTS.md`: React SPA served only at `GET /` using `HashRouter`, single-file bundle built via `npm --prefix frontend run build`, no new top-level paths or URL query clutter.
- No backend or API contract changes.
- Update `MEMORY.md` to document the preserved filter behavior.
- Verification before completion: `node --test frontend/src/filterState.test.js`, `npm --prefix frontend run build`, and `cargo test` with zero warnings.

## Review Focus

1. Editing or deleting the last link using a currently selected tag prunes that tag on the backend — `reconcileFilters` must drop the pruned tag so the user is not stuck on an empty filtered view with an invisible active tag. (Tested in Task 1.)
2. Editing or deleting the last untagged (or last tagged) link while `uncategorized` is active hides the `uncategorized` pill — `reconcileFilters` must clear `uncategorizedSelected` so the filter does not stay invisibly stuck on. (Tested in Task 1.)
3. Editing a link (or clicking Cancel, New, Delete, or browser Back) with both search text and multiple tags active must preserve `query` and all still-valid tags unchanged. (Tested in Task 1 & verified in Task 2.)
4. Links with missing or non-array `tags` fields must be treated as untagged without throwing during `hasMixedTagging` / `reconcileFilters`. (Tested in Task 1.)
5. Session expiration (`handleUnauthorized` in single-user mode) must reset filter state to `INITIAL_FILTER_STATE` so a fresh login starts unfiltered. (Implemented in Task 2.)

---

### Task 1: Filter State Helpers and Unit Tests

**Files:**
- Create: `frontend/src/filterState.js`
- Test: `frontend/src/filterState.test.js`

**Interfaces:**
- Consumes: none
- Produces (from `frontend/src/filterState.js`):
  - `INITIAL_FILTER_STATE`: `{ query: '', selectedTags: [], uncategorizedSelected: false }`
  - `hasMixedTagging(links: Record<string, { target?: string, tags?: string[] }>): boolean`
  - `reconcileFilters(filters: { query: string, selectedTags: string[], uncategorizedSelected: boolean }, links: Record<string, { target?: string, tags?: string[] }>, tags: string[]): { query: string, selectedTags: string[], uncategorizedSelected: boolean }`

- [ ] **Step 1: Write the failing unit tests in `frontend/src/filterState.test.js`**

```js
import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import {
  INITIAL_FILTER_STATE,
  hasMixedTagging,
  reconcileFilters,
} from './filterState.js';

describe('hasMixedTagging', () => {
  it('returns true when both tagged and untagged links exist', () => {
    const links = {
      docs: { target: 'https://example.com/docs', tags: ['work'] },
      notes: { target: 'https://example.com/notes', tags: [] },
    };
    assert.equal(hasMixedTagging(links), true);
  });

  it('returns false when all links are tagged, all untagged, or empty', () => {
    assert.equal(hasMixedTagging({}), false);
    assert.equal(
      hasMixedTagging({
        docs: { target: 'https://example.com/docs', tags: ['work'] },
      }),
      false
    );
    assert.equal(
      hasMixedTagging({
        notes: { target: 'https://example.com/notes' },
      }),
      false
    );
  });
});

describe('reconcileFilters', () => {
  it('preserves query, valid tags, and uncategorizedSelected and returns same reference when unchanged', () => {
    const filters = {
      query: 'doc',
      selectedTags: ['work'],
      uncategorizedSelected: true,
    };
    const links = {
      docs: { target: 'https://example.com/docs', tags: ['work'] },
      notes: { target: 'https://example.com/notes', tags: [] },
    };
    const result = reconcileFilters(filters, links, ['work', 'personal']);
    assert.equal(result, filters);
  });

  it('drops pruned tags while preserving query and remaining valid tags', () => {
    const filters = {
      query: 'ex',
      selectedTags: ['work', 'pruned'],
      uncategorizedSelected: false,
    };
    const links = {
      docs: { target: 'https://example.com/docs', tags: ['work'] },
    };
    const result = reconcileFilters(filters, links, ['work']);
    assert.deepEqual(result, {
      query: 'ex',
      selectedTags: ['work'],
      uncategorizedSelected: false,
    });
  });

  it('clears uncategorizedSelected when mixed tagging no longer holds', () => {
    const filters = {
      query: 'doc',
      selectedTags: ['work'],
      uncategorizedSelected: true,
    };
    const links = {
      docs: { target: 'https://example.com/docs', tags: ['work'] },
    };
    const result = reconcileFilters(filters, links, ['work']);
    assert.deepEqual(result, {
      query: 'doc',
      selectedTags: ['work'],
      uncategorizedSelected: false,
    });
  });

  it('exposes empty INITIAL_FILTER_STATE', () => {
    assert.deepEqual(INITIAL_FILTER_STATE, {
      query: '',
      selectedTags: [],
      uncategorizedSelected: false,
    });
  });
});
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `node --test frontend/src/filterState.test.js`
Expected: FAIL with `ERR_MODULE_NOT_FOUND` for `./filterState.js`.

- [ ] **Step 3: Implement `frontend/src/filterState.js`**

Export `INITIAL_FILTER_STATE`, `hasMixedTagging(links)`, and `reconcileFilters(filters, links, tags)`:
- `hasMixedTagging(links)`: iterate `Object.values(links || {})`, track `hasTagged` (`Array.isArray(entry?.tags) && entry.tags.length > 0`) and `hasUntagged` (otherwise), returning `true` as soon as both are true, else `false`.
- `reconcileFilters(filters, links, tags)`: filter `filters.selectedTags` to items present in `tags`, compute `nextUncategorized = filters.uncategorizedSelected && hasMixedTagging(links)`, and return `filters` unchanged if neither `selectedTags.length` nor `uncategorizedSelected` changed; otherwise return `{ ...filters, selectedTags: nextSelectedTags, uncategorizedSelected: nextUncategorized }`.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `node --test frontend/src/filterState.test.js`
Expected: PASS (all tests green).

---

### Task 2: Lift Filter State to `App.jsx`, Update `LinkList.jsx`, and Document in `MEMORY.md`

**Files:**
- Modify: `frontend/src/App.jsx:1-132`
- Modify: `frontend/src/components/LinkList.jsx:1-161`
- Modify: `MEMORY.md:35-42`

**Interfaces:**
- Consumes (from Task 1 `frontend/src/filterState.js`):
  - `INITIAL_FILTER_STATE`
  - `hasMixedTagging(links)`
  - `reconcileFilters(filters, links, tags)`
- Produces:
  - `LinkList({ links, tags = [], filters = INITIAL_FILTER_STATE, onFiltersChange })`

- [ ] **Step 1: Lift filter state in `frontend/src/App.jsx`**

- Import `{ INITIAL_FILTER_STATE, reconcileFilters }` from `./filterState.js`.
- Add `const [filters, setFilters] = useState(INITIAL_FILTER_STATE);` in `App`.
- In `handleDataUpdated(data)`: compute `nextLinks = data.links || {}` and `nextTags = Array.isArray(data.tags) ? data.tags : []`, update `links` and `tags`, and call `setFilters((prev) => reconcileFilters(prev, nextLinks, nextTags))`.
- In `handleUnauthorized`: reset `setFilters(INITIAL_FILTER_STATE)` when switching to `'unauthenticated'`.
- Pass `filters={filters}` and `onFiltersChange={setFilters}` to `<LinkList />` on the `/` route.

- [ ] **Step 2: Update `frontend/src/components/LinkList.jsx` to use lifted filter props**

- Import `{ INITIAL_FILTER_STATE, hasMixedTagging }` from `../filterState.js`.
- Change signature to `export default function LinkList({ links, tags = [], filters = INITIAL_FILTER_STATE, onFiltersChange })`.
- Destructure `const { query, selectedTags, uncategorizedSelected } = filters;` and remove the local `query`, `selectedTags`, `uncategorizedSelected` `useState` calls and their two reconciliation `useEffect` hooks.
- Replace the inline `showUncategorized` loop with `const showUncategorized = useMemo(() => hasMixedTagging(links), [links]);`.
- Update the search input `onChange`, `toggleTag`, and `uncategorized` button `onClick` to update state via `onFiltersChange((prev) => ...)`.

- [ ] **Step 3: Update `MEMORY.md`**

- In section `### 3. React UI (frontend/)` under `Links list (LinkList.jsx, /#/)`, note that filter state (`query`, selected tags, and `uncategorized`) is lifted into `App.jsx` so it is preserved across navigating to/from `EditLink` (Save, Cancel, Delete, New, and browser Back), reconciled on data updates, and reset on full page reload or logout.

- [ ] **Step 4: Run verification suite**

Run:
1. `node --test frontend/src/filterState.test.js` — Expected: all tests PASS.
2. `npm --prefix frontend run build` — Expected: Vite single-file build succeeds with 0 errors and outputs `frontend/dist/index.html`.
3. `cargo test` — Expected: all Rust tests PASS with zero compiler warnings.
