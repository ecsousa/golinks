// SPDX-License-Identifier: AGPL-3.0-or-later

export const INITIAL_FILTER_STATE = {
  query: '',
  selectedTags: [],
  uncategorizedSelected: false,
};

export function hasMixedTagging(links) {
  let hasTagged = false;
  let hasUntagged = false;
  const items = Array.isArray(links) ? links : Object.values(links || {});
  for (const entry of items) {
    if (Array.isArray(entry?.tags) && entry.tags.length > 0) {
      hasTagged = true;
    } else {
      hasUntagged = true;
    }
    if (hasTagged && hasUntagged) {
      return true;
    }
  }
  return false;
}

export function reconcileFilters(filters, links, tags) {
  const availableTags = Array.isArray(tags) ? tags : [];
  const nextSelectedTags = filters.selectedTags.filter((tag) =>
    availableTags.includes(tag)
  );
  const nextUncategorized =
    filters.uncategorizedSelected && hasMixedTagging(links);

  if (
    nextSelectedTags.length === filters.selectedTags.length &&
    nextUncategorized === filters.uncategorizedSelected
  ) {
    return filters;
  }

  return {
    ...filters,
    selectedTags: nextSelectedTags,
    uncategorizedSelected: nextUncategorized,
  };
}
