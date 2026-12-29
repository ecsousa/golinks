// SPDX-License-Identifier: AGPL-3.0-or-later

import React, { useEffect, useMemo, useState } from 'react';
import { useNavigate } from 'react-router-dom';
import { INITIAL_FILTER_STATE, hasMixedTagging } from '../filterState.js';
import { buildOpenSearchUrl } from '../openUrl.js';
import ThemeToggleButton from './ThemeToggleButton.jsx';

export default function LinkList({
  links,
  tags = [],
  filters = INITIAL_FILTER_STATE,
  onFiltersChange,
  theme = 'light',
  onToggleTheme,
}) {
  const navigate = useNavigate();
  const { query, selectedTags, uncategorizedSelected } = filters;
  const [promptLink, setPromptLink] = useState(null); // { key, target } | null
  const [paramValue, setParamValue] = useState('');

  const showUncategorized = useMemo(() => hasMixedTagging(links), [links]);

  function toggleTag(tag) {
    onFiltersChange?.((prev) => ({
      ...prev,
      selectedTags: prev.selectedTags.includes(tag)
        ? prev.selectedTags.filter((t) => t !== tag)
        : [...prev.selectedTags, tag],
    }));
  }

  const entries = useMemo(() => {
    const items = Array.isArray(links) ? [...links] : [];
    items.sort((a, b) => {
      const keyCmp = (a.key || '').localeCompare(b.key || '');
      if (keyCmp !== 0) return keyCmp;
      return (
        Number((a.target || '').includes('%s')) -
        Number((b.target || '').includes('%s'))
      );
    });
    const q = query.trim().toLowerCase();
    const hasTagFilter = selectedTags.length > 0 || uncategorizedSelected;
    return items.filter((entry) => {
      const key = entry?.key || '';
      const target = entry?.target || '';
      const linkTags = Array.isArray(entry?.tags) ? entry.tags : [];
      if (q && !key.toLowerCase().includes(q) && !target.toLowerCase().includes(q)) {
        return false;
      }
      if (hasTagFilter) {
        const matchesTag = linkTags.some((t) => selectedTags.includes(t));
        const matchesUncategorized = uncategorizedSelected && linkTags.length === 0;
        if (!matchesTag && !matchesUncategorized) {
          return false;
        }
      }
      return true;
    });
  }, [links, query, selectedTags, uncategorizedSelected]);

  useEffect(() => {
    if (!promptLink) return;
    function onKeyDown(e) {
      if (e.key === 'Escape') {
        setPromptLink(null);
      }
    }
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [promptLink]);

  function handleOpenClick(e, key, target) {
    e.stopPropagation();
    if (target.includes('%s')) {
      e.preventDefault();
      setParamValue('');
      setPromptLink({ key, target });
    }
  }

  function handlePromptSubmit(e) {
    e.preventDefault();
    if (!promptLink) return;
    const trimmed = paramValue.trim();
    if (!trimmed) return;
    const url = buildOpenSearchUrl(promptLink.key, trimmed);
    window.open(url, '_blank', 'noopener,noreferrer');
    setPromptLink(null);
  }

  function buildEditRoute(key, target) {
    const base = `/edit/${encodeURIComponent(key)}`;
    const hasDuplicateKey =
      Array.isArray(links) &&
      links.filter((item) => item?.key === key).length > 1;
    if (hasDuplicateKey || target.includes('%s')) {
      return `${base}?target=${encodeURIComponent(target)}`;
    }
    return base;
  }

  return (
    <div className="page-shell">
      <header className="page-header">
        <div>
          <h1>Golinks</h1>
          <p className="muted">{links.length} links configured</p>
        </div>
        <div className="header-actions">
          <ThemeToggleButton theme={theme} onToggle={onToggleTheme} />
          <button
            type="button"
            className="btn btn-secondary btn-icon"
            onClick={() => navigate('/settings')}
            aria-label="Settings"
            title="Settings"
          >
            <svg
              width="18"
              height="18"
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              strokeWidth="2"
              strokeLinecap="round"
              strokeLinejoin="round"
              aria-hidden="true"
            >
              <circle cx="12" cy="12" r="3" />
              <path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33H9a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9c.26.604.852.997 1.51 1H21a2 2 0 1 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z" />
            </svg>
          </button>
          <button
            type="button"
            className="btn btn-primary"
            onClick={() => navigate('/edit')}
          >
            New
          </button>
        </div>
      </header>

      <div className="search-bar">
        <input
          type="search"
          placeholder="Filter links by keyword or target…"
          value={query}
          onChange={(e) => {
            const value = e.target.value;
            onFiltersChange?.((prev) => ({ ...prev, query: value }));
          }}
          aria-label="Filter links"
        />
      </div>

      {(tags.length > 0 || showUncategorized) && (
        <div className="tag-filter-bar" role="group" aria-label="Filter by tags">
          {tags.map((tag) => {
            const active = selectedTags.includes(tag);
            return (
              <button
                key={tag}
                type="button"
                className={active ? 'tag-pill active' : 'tag-pill'}
                aria-pressed={active}
                onClick={() => toggleTag(tag)}
              >
                {tag}
              </button>
            );
          })}
          {showUncategorized && (
            <button
              type="button"
              className={
                uncategorizedSelected
                  ? 'tag-pill tag-pill-pseudo active'
                  : 'tag-pill tag-pill-pseudo'
              }
              aria-pressed={uncategorizedSelected}
              onClick={() =>
                onFiltersChange?.((prev) => ({
                  ...prev,
                  uncategorizedSelected: !prev.uncategorizedSelected,
                }))
              }
            >
              uncategorized
            </button>
          )}
        </div>
      )}

      {entries.length === 0 ? (
        <div className="empty-state card">
          {links.length === 0 ? (
            <p className="muted">No links yet. Click &ldquo;New&rdquo; to create your first link.</p>
          ) : (
            <p className="muted">
              No links match the current filter
              {query.trim() ? ` (“${query.trim()}”)` : ''}.
            </p>
          )}
        </div>
      ) : (
        <ul className="link-list">
          {entries.map((entry) => {
            const key = entry?.key || '';
            const target = entry?.target || '';
            const linkTags = Array.isArray(entry?.tags) ? entry.tags : [];
            return (
              <li
                key={`${key}\0${target}`}
                className="link-item"
                onClick={() =>
                  navigate(buildEditRoute(key, target), {
                    state: { editTarget: target },
                  })
                }
                onKeyDown={(e) => {
                  if (e.key === 'Enter' || e.key === ' ') {
                    e.preventDefault();
                    navigate(buildEditRoute(key, target), {
                      state: { editTarget: target },
                    });
                  }
                }}
                role="button"
                tabIndex={0}
              >
                <div className="link-main">
                  <div className="link-key-row">
                    <span className="link-key">{key}</span>
                    {linkTags.length > 0 && (
                      <span className="link-tags">
                        {linkTags.map((tag) => (
                          <span key={tag} className="tag-badge">
                            {tag}
                          </span>
                        ))}
                      </span>
                    )}
                  </div>
                  <span className="link-target">{target}</span>
                </div>
                <a
                  className="link-open"
                  href={buildOpenSearchUrl(key)}
                  target="_blank"
                  rel="noopener noreferrer"
                  onClick={(e) => handleOpenClick(e, key, target)}
                  title={`Open ${key}`}
                >
                  Open ↗
                </a>
              </li>
            );
          })}
        </ul>
      )}

      {promptLink && (
        <div
          className="modal-backdrop"
          onClick={() => setPromptLink(null)}
          role="dialog"
          aria-modal="true"
          aria-labelledby="param-dialog-title"
        >
          <div className="card modal-card" onClick={(e) => e.stopPropagation()}>
            <h2 id="param-dialog-title">Open &ldquo;{promptLink.key}&rdquo;</h2>
            <p className="muted modal-target">{promptLink.target}</p>
            <form onSubmit={handlePromptSubmit}>
              <div className="field">
                <label htmlFor="param-input">Parameter</label>
                <input
                  id="param-input"
                  type="text"
                  placeholder="Enter value for %s"
                  required
                  autoFocus
                  value={paramValue}
                  onChange={(e) => setParamValue(e.target.value)}
                />
              </div>
              <div className="modal-actions">
                <button
                  type="button"
                  className="btn btn-secondary"
                  onClick={() => setPromptLink(null)}
                >
                  Cancel
                </button>
                <button
                  type="submit"
                  className="btn btn-primary"
                  disabled={!paramValue.trim()}
                >
                  Go
                </button>
              </div>
            </form>
          </div>
        </div>
      )}
    </div>
  );
}
