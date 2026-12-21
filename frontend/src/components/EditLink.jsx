// SPDX-License-Identifier: AGPL-3.0-or-later

import React, { useEffect, useMemo, useRef, useState } from 'react';
import { useLocation, useNavigate, useParams } from 'react-router-dom';
import { deleteLink, saveLink, suggestLinks, UnauthorizedError } from '../api.js';
import { buildOpenSearchUrl } from '../openUrl.js';
import {
  commitTagText,
  filterTagSuggestions,
  moveHighlightIndex,
  resolveTagKeyAction,
} from '../tagAutocomplete.js';

const PENDING_QUERY_COOKIE = 'golinks_pending_query';

function clearPendingQueryCookie() {
  const secureAttr = window.location.protocol === 'https:' ? '; Secure' : '';
  document.cookie = `${PENDING_QUERY_COOKIE}=; Path=/; Max-Age=0; SameSite=Lax${secureAttr}`;
}

function decodeBase64UrlUtf8(raw) {
  const normalized = raw.replace(/-/g, '+').replace(/_/g, '/');
  const padLen = (4 - (normalized.length % 4)) % 4;
  const padded = normalized + '='.repeat(padLen);
  const binary = window.atob(padded);
  const bytes = Uint8Array.from(binary, (c) => c.charCodeAt(0));
  return new TextDecoder().decode(bytes);
}

function readMissContextFromCookie(expectedKey) {
  const cookiePairs = document.cookie ? document.cookie.split(';') : [];
  let rawValue = null;
  for (const pair of cookiePairs) {
    const idx = pair.indexOf('=');
    if (idx === -1) continue;
    const name = pair.slice(0, idx).trim();
    if (name === PENDING_QUERY_COOKIE) {
      rawValue = pair.slice(idx + 1).trim();
      break;
    }
  }
  if (!rawValue) return null;

  try {
    const parsed = JSON.parse(decodeBase64UrlUtf8(rawValue));
    if (
      parsed &&
      parsed.key === expectedKey &&
      typeof parsed.rest === 'string'
    ) {
      return { key: expectedKey, rest: parsed.rest };
    }
  } catch {
    // Ignore malformed cookie values
  }
  return null;
}

function readMissContextFromState(locationState, expectedKey) {
  const ctx = locationState?.missContext;
  if (ctx && ctx.key === expectedKey && typeof ctx.rest === 'string') {
    return { key: expectedKey, rest: ctx.rest };
  }
  return null;
}

function safeDecodeQuery(raw) {
  try {
    return decodeURIComponent(raw);
  } catch {
    return raw;
  }
}

export default function EditLink({
  links,
  allTags = [],
  onDataUpdated,
  onUnauthorized,
}) {
  const { keyword: rawParam } = useParams();
  const location = useLocation();
  const navigate = useNavigate();
  const tagInputRef = useRef(null);
  const optionRefs = useRef([]);

  const routeKeyword = rawParam ? decodeURIComponent(rawParam) : '';
  const isExisting = Boolean(
    routeKeyword && Object.prototype.hasOwnProperty.call(links, routeKeyword)
  );
  const existingEntry = isExisting ? links[routeKeyword] : null;

  const [keyInput, setKeyInput] = useState(routeKeyword);
  const [targetInput, setTargetInput] = useState(existingEntry?.target || '');
  const [tags, setTags] = useState(() =>
    Array.isArray(existingEntry?.tags) ? [...existingEntry.tags] : []
  );
  const [tagInput, setTagInput] = useState('');
  const [activeSuggestionIndex, setActiveSuggestionIndex] = useState(0);
  const [dropdownDismissed, setDropdownDismissed] = useState(false);
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);
  const [suggestions, setSuggestions] = useState([]);
  const [missContext, setMissContext] = useState(() => {
    if (isExisting || !routeKeyword) return null;
    return (
      readMissContextFromCookie(routeKeyword) ||
      readMissContextFromState(location.state, routeKeyword)
    );
  });
  const lastConsumedKeyRef = useRef(routeKeyword);
  const fromMiss = Boolean(missContext);
  const pendingRestRaw = missContext?.rest || '';

  const tagSuggestions = useMemo(
    () => filterTagSuggestions(tagInput, allTags, tags),
    [tagInput, allTags, tags]
  );
  const showTagSuggestions =
    !busy && !dropdownDismissed && tagSuggestions.length > 0;
  const safeActiveIndex =
    activeSuggestionIndex >= 0 && activeSuggestionIndex < tagSuggestions.length
      ? activeSuggestionIndex
      : 0;

  useEffect(() => {
    setKeyInput(routeKeyword);
    setTargetInput(existingEntry?.target || '');
    setTags(Array.isArray(existingEntry?.tags) ? [...existingEntry.tags] : []);
    setTagInput('');
    setActiveSuggestionIndex(0);
    setDropdownDismissed(false);
    setError('');
  }, [routeKeyword, existingEntry]);

  useEffect(() => {
    setActiveSuggestionIndex(0);
  }, [tagSuggestions]);

  useEffect(() => {
    if (!showTagSuggestions) return;
    optionRefs.current[safeActiveIndex]?.scrollIntoView({ block: 'nearest' });
  }, [showTagSuggestions, safeActiveIndex]);

  useEffect(() => {
    let nextCtx = missContext;
    if (lastConsumedKeyRef.current !== routeKeyword) {
      lastConsumedKeyRef.current = routeKeyword;
      nextCtx =
        !isExisting && routeKeyword
          ? readMissContextFromCookie(routeKeyword) ||
            readMissContextFromState(location.state, routeKeyword)
          : null;
      setMissContext(nextCtx);
    } else if (isExisting || !routeKeyword) {
      nextCtx = null;
      setMissContext(null);
    }
    clearPendingQueryCookie();

    if (!isExisting && routeKeyword && nextCtx) {
      const existingStateCtx = readMissContextFromState(
        location.state,
        routeKeyword
      );
      if (!existingStateCtx || existingStateCtx.rest !== nextCtx.rest) {
        const baseState =
          location.state && typeof location.state === 'object'
            ? location.state
            : {};
        navigate(location.pathname, {
          replace: true,
          state: {
            ...baseState,
            missContext: { key: routeKeyword, rest: nextCtx.rest },
          },
        });
      }
    }
  }, [
    routeKeyword,
    isExisting,
    missContext,
    location.pathname,
    location.state,
    navigate,
  ]);

  useEffect(() => {
    if (isExisting || !routeKeyword || !fromMiss) {
      setSuggestions([]);
      return;
    }
    let cancelled = false;
    suggestLinks(routeKeyword)
      .then((items) => {
        if (!cancelled) {
          setSuggestions(items);
        }
      })
      .catch((err) => {
        if (cancelled) return;
        if (err instanceof UnauthorizedError) {
          onUnauthorized(err.oidcEnabled);
          return;
        }
        setSuggestions([]);
      });
    return () => {
      cancelled = true;
    };
  }, [routeKeyword, isExisting, fromMiss, onUnauthorized]);

  function handleSuggestionClick(suggestedKey) {
    const paramValue = pendingRestRaw ? safeDecodeQuery(pendingRestRaw) : '';
    window.location.assign(buildOpenSearchUrl(suggestedKey, paramValue));
  }

  function selectTagSuggestion(tag) {
    setTags((prev) => commitTagText(tag, prev));
    setTagInput('');
    setActiveSuggestionIndex(0);
    setDropdownDismissed(false);
    tagInputRef.current?.focus();
  }

  function handleTagInputChange(e) {
    const val = e.target.value;
    setDropdownDismissed(false);
    if (/\s/.test(val)) {
      const endsWithSpace = /\s$/.test(val);
      const parts = val.split(/\s+/);
      const toCommit = endsWithSpace ? parts : parts.slice(0, -1);
      const remainder = endsWithSpace ? '' : parts[parts.length - 1];
      setTags((prev) => commitTagText(toCommit.join(' '), prev));
      setTagInput(remainder);
      return;
    }
    setTagInput(val);
  }

  function handleTagKeyDown(e) {
    const action = resolveTagKeyAction({
      key: e.key,
      shiftKey: e.shiftKey,
      isComposing: Boolean(e.nativeEvent?.isComposing),
      keyCode: e.keyCode,
      showSuggestions: showTagSuggestions,
      hasInput: Boolean(tagInput.trim()),
      hasTags: tags.length > 0,
    });

    if (action === 'next') {
      e.preventDefault();
      setActiveSuggestionIndex((idx) =>
        moveHighlightIndex(idx, 1, tagSuggestions.length)
      );
    } else if (action === 'prev') {
      e.preventDefault();
      setActiveSuggestionIndex((idx) =>
        moveHighlightIndex(idx, -1, tagSuggestions.length)
      );
    } else if (action === 'accept') {
      e.preventDefault();
      selectTagSuggestion(tagSuggestions[safeActiveIndex]);
    } else if (action === 'dismiss') {
      e.preventDefault();
      setDropdownDismissed(true);
    } else if (action === 'commit') {
      e.preventDefault();
      setTags((prev) => commitTagText(tagInput, prev));
      setTagInput('');
    } else if (action === 'remove-last' && tagInput === '') {
      setTags((prev) => prev.slice(0, -1));
    }
  }

  function handleTagBlur() {
    setDropdownDismissed(false);
    if (tagInput.trim()) {
      setTags((prev) => commitTagText(tagInput, prev));
      setTagInput('');
    }
  }

  function handleAddTagClick() {
    if (tagInput.trim()) {
      setTags((prev) => commitTagText(tagInput, prev));
      setTagInput('');
    }
    tagInputRef.current?.focus();
  }

  function handleRemoveTag(tagToRemove) {
    setTags((prev) => prev.filter((t) => t !== tagToRemove));
  }

  async function handleSave(e) {
    e.preventDefault();
    const finalTags = commitTagText(tagInput, tags);
    setTags(finalTags);
    setTagInput('');
    setError('');
    setBusy(true);
    try {
      const updated = await saveLink({
        originalKey: isExisting ? routeKeyword : undefined,
        key: keyInput.trim(),
        target: targetInput.trim(),
        tags: finalTags,
      });
      onDataUpdated(updated);
      navigate('/', { replace: true });
    } catch (err) {
      if (err instanceof UnauthorizedError) {
        onUnauthorized(err.oidcEnabled);
        return;
      }
      setError(err.message || 'Failed to save link.');
      setBusy(false);
    }
  }

  async function handleDelete() {
    if (!isExisting) return;
    setError('');
    setBusy(true);
    try {
      const updated = await deleteLink(routeKeyword);
      onDataUpdated(updated);
      navigate('/', { replace: true });
    } catch (err) {
      if (err instanceof UnauthorizedError) {
        onUnauthorized(err.oidcEnabled);
        return;
      }
      setError(err.message || 'Failed to delete link.');
      setBusy(false);
    }
  }

  return (
    <div className="page-shell">
      {!isExisting && routeKeyword && fromMiss && suggestions.length > 0 && (
        <section className="card suggestions-card" aria-label="Did you mean?">
          <h2>Did you mean?</h2>
          {pendingRestRaw && (
            <p className="muted suggestions-query">
              Redirecting with query: <code>{safeDecodeQuery(pendingRestRaw)}</code>
            </p>
          )}
          <div className="suggestions-list">
            {suggestions.map((item) => (
              <button
                key={item.key}
                type="button"
                className="suggestion-item"
                onClick={() => handleSuggestionClick(item.key)}
                disabled={busy}
              >
                <span className="suggestion-key">{item.key}</span>
                <span className="suggestion-target">{item.target}</span>
              </button>
            ))}
          </div>
        </section>
      )}
      <div className="card edit-card">
        <h1>{isExisting ? `Edit "${routeKeyword}"` : 'New Link'}</h1>
        {error && (
          <p className="error" role="alert">
            {error}
          </p>
        )}
        <form onSubmit={handleSave}>
          <div className="field">
            <label htmlFor="link-keyword">Link Keyword</label>
            <input
              id="link-keyword"
              type="text"
              placeholder="e.g. google"
              required
              autoFocus={!routeKeyword}
              value={keyInput}
              onChange={(e) => setKeyInput(e.target.value)}
              disabled={busy}
            />
          </div>

          <div className="field">
            <label htmlFor="link-target">Link Target</label>
            <input
              id="link-target"
              type="url"
              placeholder="https://www.google.com/search?q=%s"
              required
              autoFocus={Boolean(routeKeyword)}
              value={targetInput}
              onChange={(e) => setTargetInput(e.target.value)}
              disabled={busy}
            />
            <span className="hint">
              Include <code>%s</code> to substitute URL-encoded query parameters.
            </span>
          </div>

          <div className="field">
            <label htmlFor="link-tags">Tags</label>
            <div className="tag-input-row">
              <div className="tag-input-container">
                <div
                  className="tag-input-box"
                  onClick={() => tagInputRef.current?.focus()}
                >
                  {tags.map((tag) => (
                    <span key={tag} className="tag-chip">
                      {tag}
                      <button
                        type="button"
                        className="tag-chip-remove"
                        onClick={(e) => {
                          e.stopPropagation();
                          handleRemoveTag(tag);
                        }}
                        disabled={busy}
                        aria-label={`Remove tag ${tag}`}
                      >
                        &times;
                      </button>
                    </span>
                  ))}
                  <input
                    id="link-tags"
                    ref={tagInputRef}
                    type="text"
                    className="tag-input-field"
                    role="combobox"
                    aria-autocomplete="list"
                    aria-expanded={showTagSuggestions}
                    aria-controls="tag-suggestions-listbox"
                    aria-activedescendant={
                      showTagSuggestions
                        ? `tag-suggestion-${safeActiveIndex}`
                        : undefined
                    }
                    autoComplete="off"
                    placeholder={tags.length === 0 ? 'e.g. work docs' : ''}
                    value={tagInput}
                    onChange={handleTagInputChange}
                    onKeyDown={handleTagKeyDown}
                    onBlur={handleTagBlur}
                    disabled={busy}
                  />
                </div>
                {showTagSuggestions && (
                  <ul
                    id="tag-suggestions-listbox"
                    role="listbox"
                    className="tag-suggestions-dropdown"
                    onMouseDown={(e) => e.preventDefault()}
                  >
                    {tagSuggestions.map((tag, index) => (
                      <li
                        key={tag}
                        id={`tag-suggestion-${index}`}
                        ref={(el) => {
                          optionRefs.current[index] = el;
                        }}
                        role="option"
                        aria-selected={index === safeActiveIndex}
                        className={`tag-suggestion-option${
                          index === safeActiveIndex ? ' active' : ''
                        }`}
                        onMouseDown={(e) => {
                          e.preventDefault();
                          selectTagSuggestion(tag);
                        }}
                        onMouseEnter={() => setActiveSuggestionIndex(index)}
                      >
                        {tag}
                      </li>
                    ))}
                  </ul>
                )}
              </div>
              <button
                type="button"
                className="btn btn-secondary"
                onMouseDown={(e) => e.preventDefault()}
                onClick={handleAddTagClick}
                disabled={busy || !tagInput.trim()}
              >
                Add
              </button>
            </div>
            <span className="hint">
              Separate tags with spaces, pick a suggestion with Enter/Tab, leave the box, or click Add.
            </span>
          </div>

          <div className="actions">
            <div className="actions-left">
              <button
                type="submit"
                className="btn btn-primary"
                onMouseDown={(e) => e.preventDefault()}
                disabled={busy}
              >
                {busy ? 'Saving…' : 'Save'}
              </button>
              <button
                type="button"
                className="btn btn-secondary"
                onClick={() => navigate('/')}
                disabled={busy}
              >
                Cancel
              </button>
            </div>
            {isExisting && (
              <button
                type="button"
                className="btn btn-danger"
                onClick={handleDelete}
                disabled={busy}
              >
                Delete
              </button>
            )}
          </div>
        </form>
      </div>
    </div>
  );
}
