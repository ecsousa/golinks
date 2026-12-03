import React, { useCallback, useEffect, useState } from 'react';
import { useNavigate } from 'react-router-dom';
import { getConfig, saveConfig, UnauthorizedError } from '../api.js';

const MAX_FALLBACK_URL_CHARS = 512;

function validateFallbackSearchUrl(raw) {
  const trimmed = raw.trim();
  if (!trimmed) {
    return null;
  }
  if ([...trimmed].length > MAX_FALLBACK_URL_CHARS) {
    return 'Fallback search URL must be at most 512 characters.';
  }
  if (!trimmed.includes('%s')) {
    return "Fallback search URL must contain '%s'.";
  }
  if (!/^[\x21-\x7e]+$/.test(trimmed)) {
    return 'Fallback search URL must be a valid http:// or https:// URL without spaces or control characters.';
  }
  if (
    !(trimmed.startsWith('http://') || trimmed.startsWith('https://')) ||
    trimmed.startsWith('http:///') ||
    trimmed.startsWith('https:///')
  ) {
    return 'Fallback search URL must be a valid http:// or https:// URL.';
  }
  try {
    const parsed = new URL(trimmed);
    if (
      (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') ||
      !parsed.hostname
    ) {
      return 'Fallback search URL must be a valid http:// or https:// URL.';
    }
  } catch {
    return 'Fallback search URL must be a valid http:// or https:// URL.';
  }
  return null;
}

export default function Settings({ onUnauthorized }) {
  const navigate = useNavigate();
  const [fallbackSearchUrl, setFallbackSearchUrl] = useState('');
  const [loading, setLoading] = useState(true);
  const [loadError, setLoadError] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [savedNotice, setSavedNotice] = useState('');

  const loadConfig = useCallback(async () => {
    setLoading(true);
    setLoadError('');
    try {
      const cfg = await getConfig();
      setFallbackSearchUrl(cfg.fallbackSearchUrl || '');
      setError('');
    } catch (err) {
      if (err instanceof UnauthorizedError) {
        onUnauthorized?.(err.oidcEnabled);
        return;
      }
      setLoadError(err.message || 'Failed to load settings.');
    } finally {
      setLoading(false);
    }
  }, [onUnauthorized]);

  useEffect(() => {
    loadConfig();
  }, [loadConfig]);

  async function handleSave(e) {
    e.preventDefault();
    setSavedNotice('');

    const validationError = validateFallbackSearchUrl(fallbackSearchUrl);
    if (validationError) {
      setError(validationError);
      return;
    }

    setError('');
    setBusy(true);
    try {
      const updated = await saveConfig({
        fallbackSearchUrl: fallbackSearchUrl.trim(),
      });
      setFallbackSearchUrl(updated.fallbackSearchUrl || '');
      setSavedNotice('Settings saved.');
    } catch (err) {
      if (err instanceof UnauthorizedError) {
        onUnauthorized?.(err.oidcEnabled);
        return;
      }
      setError(err.message || 'Failed to save settings.');
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="page-shell">
      <div className="card edit-card">
        <h1>Settings</h1>
        {loading ? (
          <p className="muted">Loading…</p>
        ) : loadError ? (
          <>
            <p className="error" role="alert">
              {loadError}
            </p>
            <div className="actions">
              <div className="actions-left">
                <button
                  type="button"
                  className="btn btn-primary"
                  onClick={loadConfig}
                >
                  Retry
                </button>
                <button
                  type="button"
                  className="btn btn-secondary"
                  onClick={() => navigate('/')}
                >
                  Back
                </button>
              </div>
            </div>
          </>
        ) : (
          <>
            {error && (
              <p className="error" role="alert">
                {error}
              </p>
            )}
            {savedNotice && (
              <p className="status-message" role="status">
                {savedNotice}
              </p>
            )}
            <form onSubmit={handleSave} noValidate>
              <div className="field">
                <label htmlFor="fallback-search-url">Fallback Search URL</label>
                <input
                  id="fallback-search-url"
                  type="text"
                  placeholder="https://search.example.com/?q=%s"
                  maxLength={MAX_FALLBACK_URL_CHARS}
                  autoFocus
                  value={fallbackSearchUrl}
                  onChange={(e) => {
                    setFallbackSearchUrl(e.target.value);
                    if (savedNotice) setSavedNotice('');
                  }}
                  disabled={busy}
                />
                <span className="hint">
                  Optional. When set, unmatched go-links redirect here with{' '}
                  <code>%s</code> replaced by your entire query, allowing{' '}
                  <code>golinks</code> to act as your browser&apos;s default
                  search engine. Leave empty to open the create-link page on
                  misses.
                </span>
              </div>

              <div className="actions">
                <div className="actions-left">
                  <button
                    type="submit"
                    className="btn btn-primary"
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
                    Back
                  </button>
                </div>
              </div>
            </form>
          </>
        )}
      </div>
    </div>
  );
}
