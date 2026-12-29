// SPDX-License-Identifier: AGPL-3.0-or-later

export const THEME_STORAGE_KEY = 'golinks-theme';

const DARK_MEDIA_QUERY = '(prefers-color-scheme: dark)';

export function getStoredTheme() {
  try {
    const value = window.localStorage.getItem(THEME_STORAGE_KEY);
    if (value === 'light' || value === 'dark') {
      return value;
    }
  } catch {
    // Ignore storage access errors (e.g. private mode / blocked storage)
  }
  return null;
}

export function getSystemTheme() {
  try {
    if (typeof window.matchMedia === 'function') {
      return window.matchMedia(DARK_MEDIA_QUERY).matches ? 'dark' : 'light';
    }
  } catch {
    // Fallback below
  }
  return 'light';
}

export function getEffectiveTheme() {
  return getStoredTheme() ?? getSystemTheme();
}

export function applyThemeAttribute(theme) {
  document.documentElement.dataset.theme = theme;
  document.documentElement.style.colorScheme = theme;
}

export function saveThemePreference(theme) {
  try {
    window.localStorage.setItem(THEME_STORAGE_KEY, theme);
  } catch {
    // Ignore storage access errors
  }
  applyThemeAttribute(theme);
}

export function subscribeToSystemTheme(onChange) {
  let mql;
  try {
    if (typeof window.matchMedia !== 'function') {
      return () => {};
    }
    mql = window.matchMedia(DARK_MEDIA_QUERY);
  } catch {
    return () => {};
  }

  const handler = (event) => {
    if (getStoredTheme() === null) {
      const next = event.matches ? 'dark' : 'light';
      applyThemeAttribute(next);
      onChange(next);
    }
  };

  if (typeof mql.addEventListener === 'function') {
    mql.addEventListener('change', handler);
    return () => mql.removeEventListener('change', handler);
  }
  mql.addListener(handler);
  return () => mql.removeListener(handler);
}
