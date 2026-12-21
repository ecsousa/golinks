// SPDX-License-Identifier: AGPL-3.0-or-later

export function commitTagText(rawText, currentTags) {
  const words = String(rawText || '')
    .split(/\s+/)
    .map((w) => w.trim().toLowerCase())
    .filter(Boolean);
  if (words.length === 0) return currentTags;

  const next = [...currentTags];
  for (const word of words) {
    if (!next.includes(word)) {
      next.push(word);
    }
  }
  return next;
}

export function filterTagSuggestions(query, allTags, selectedTags) {
  const needle = String(query || '').trim().toLowerCase();
  if (!needle || !Array.isArray(allTags) || allTags.length === 0) {
    return [];
  }

  const excluded = new Set(
    Array.isArray(selectedTags)
      ? selectedTags.map((t) => String(t).trim().toLowerCase()).filter(Boolean)
      : []
  );

  const seen = new Set();
  const prefixMatches = [];
  const substringMatches = [];

  for (const rawTag of allTags) {
    if (typeof rawTag !== 'string') continue;
    const trimmed = rawTag.trim();
    if (!trimmed) continue;
    const lower = trimmed.toLowerCase();
    if (excluded.has(lower) || seen.has(lower)) continue;
    seen.add(lower);

    if (lower.startsWith(needle)) {
      prefixMatches.push(trimmed);
    } else if (lower.includes(needle)) {
      substringMatches.push(trimmed);
    }
  }

  const compare = (a, b) => a.toLowerCase().localeCompare(b.toLowerCase());
  prefixMatches.sort(compare);
  substringMatches.sort(compare);

  return [...prefixMatches, ...substringMatches];
}

export function moveHighlightIndex(currentIndex, delta, count) {
  if (count <= 0) return -1;
  const start = currentIndex >= 0 && currentIndex < count ? currentIndex : 0;
  return (((start + delta) % count) + count) % count;
}

export function resolveTagKeyAction({
  key,
  shiftKey = false,
  isComposing = false,
  keyCode = 0,
  showSuggestions = false,
  hasInput = false,
  hasTags = false,
}) {
  if (isComposing || keyCode === 229) return null;

  if (showSuggestions) {
    if (key === 'ArrowDown') return 'next';
    if (key === 'ArrowUp') return 'prev';
    if (key === 'Enter' || (key === 'Tab' && !shiftKey)) return 'accept';
    if (key === 'Escape') return 'dismiss';
  }

  if (key === 'Tab' && !shiftKey && hasInput) return 'commit';
  if (key === 'Backspace' && !hasInput && hasTags) return 'remove-last';
  return null;
}
