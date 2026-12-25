// SPDX-License-Identifier: AGPL-3.0-or-later

import React, { useEffect, useMemo, useRef, useState } from 'react';
import {
  useLocation,
  useNavigate,
  useParams,
  useSearchParams,
} from 'react-router-dom';
import { deleteLink, saveLink, UnauthorizedError } from '../api.js';
import {
  commitTagText,
  filterTagSuggestions,
  moveHighlightIndex,
  resolveTagKeyAction,
} from '../tagAutocomplete.js';

export default function EditLink({
  links,
  allTags = [],
  onDataUpdated,
  onUnauthorized,
}) {
  const { keyword: rawParam } = useParams();
  const [searchParams] = useSearchParams();
  const location = useLocation();
  const navigate = useNavigate();
  const tagInputRef = useRef(null);
  const optionRefs = useRef([]);
  const deleteButtonRef = useRef(null);

  const routeKeyword = rawParam ? decodeURIComponent(rawParam) : '';
  const isNewMode = searchParams.get('new') === '1';
  const queryTarget = searchParams.get('target');
  const editTarget =
    queryTarget !== null
      ? queryTarget
      : typeof location.state?.editTarget === 'string'
        ? location.state.editTarget
        : null;

  const existingEntry = useMemo(() => {
    if (!routeKeyword || isNewMode) return null;
    const list = Array.isArray(links) ? links : [];
    if (editTarget !== null) {
      return (
        list.find(
          (item) => item.key === routeKeyword && item.target === editTarget
        ) || null
      );
    }
    return list.find((item) => item.key === routeKeyword) || null;
  }, [links, routeKeyword, editTarget, isNewMode]);
  const isExisting = Boolean(existingEntry);

  const [keyInput, setKeyInput] = useState(routeKeyword);
  const [targetInput, setTargetInput] = useState(existingEntry?.target || '');
  const [tags, setTags] = useState(() =>
    Array.isArray(existingEntry?.tags) ? [...existingEntry.tags] : []
  );
  const [tagInput, setTagInput] = useState('');
  const [activeSuggestionIndex, setActiveSuggestionIndex] = useState(0);
  const [dropdownDismissed, setDropdownDismissed] = useState(false);
  const [error, setError] = useState('');
  const [busyAction, setBusyAction] = useState(null); // 'save' | 'delete' | null
  const [confirmDeleteOpen, setConfirmDeleteOpen] = useState(false);
  const busy = busyAction !== null;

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
    setConfirmDeleteOpen(false);
    setError('');
  }, [routeKeyword, existingEntry]);

  useEffect(() => {
    if (!confirmDeleteOpen) return;
    function onKeyDown(e) {
      if (e.key === 'Escape' && !busy) {
        setConfirmDeleteOpen(false);
        deleteButtonRef.current?.focus();
      }
    }
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [confirmDeleteOpen, busy]);

  useEffect(() => {
    setActiveSuggestionIndex(0);
  }, [tagSuggestions]);

  useEffect(() => {
    if (!showTagSuggestions) return;
    optionRefs.current[safeActiveIndex]?.scrollIntoView({ block: 'nearest' });
  }, [showTagSuggestions, safeActiveIndex]);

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
    if (busy) return;
    const finalTags = commitTagText(tagInput, tags);
    setTags(finalTags);
    setTagInput('');
    setError('');
    setBusyAction('save');
    try {
      const updated = await saveLink({
        originalKey: isExisting ? existingEntry.key : undefined,
        originalTarget: isExisting ? existingEntry.target : undefined,
        key: keyInput.trim().toLowerCase(),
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
      setBusyAction(null);
    }
  }

  function handleDeleteClick() {
    if (!isExisting || busy) return;
    setError('');
    setConfirmDeleteOpen(true);
  }

  function handleCancelDelete() {
    if (busy) return;
    setConfirmDeleteOpen(false);
    deleteButtonRef.current?.focus();
  }

  async function handleConfirmDelete() {
    if (!isExisting || busy) return;
    setError('');
    setBusyAction('delete');
    try {
      const updated = await deleteLink(existingEntry.key, existingEntry.target);
      onDataUpdated(updated);
      navigate('/', { replace: true });
    } catch (err) {
      if (err instanceof UnauthorizedError) {
        onUnauthorized(err.oidcEnabled);
        return;
      }
      setConfirmDeleteOpen(false);
      setError(err.message || 'Failed to delete link.');
      setBusyAction(null);
    }
  }

  return (
    <div className="page-shell">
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
                {busyAction === 'save' ? 'Saving…' : 'Save'}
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
                ref={deleteButtonRef}
                type="button"
                className="btn btn-danger"
                onClick={handleDeleteClick}
                disabled={busy}
              >
                Delete
              </button>
            )}
          </div>
        </form>
      </div>

      {confirmDeleteOpen && existingEntry && (
        <div
          className="modal-backdrop"
          onClick={handleCancelDelete}
          role="dialog"
          aria-modal="true"
          aria-labelledby="delete-dialog-title"
          aria-describedby="delete-dialog-desc"
        >
          <div className="card modal-card" onClick={(e) => e.stopPropagation()}>
            <h2 id="delete-dialog-title">
              Delete &ldquo;{existingEntry.key}&rdquo;?
            </h2>
            <p className="muted modal-target" title={existingEntry.target}>
              {existingEntry.target}
            </p>
            <p id="delete-dialog-desc" className="modal-description">
              This link will be permanently removed.
            </p>
            <div className="modal-actions">
              <button
                type="button"
                className="btn btn-secondary"
                autoFocus
                onClick={handleCancelDelete}
                disabled={busy}
              >
                Cancel
              </button>
              <button
                type="button"
                className="btn btn-danger"
                onClick={handleConfirmDelete}
                disabled={busy}
              >
                {busyAction === 'delete' ? 'Deleting…' : 'Delete'}
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
