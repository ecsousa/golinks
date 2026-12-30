// SPDX-License-Identifier: AGPL-3.0-or-later

export function resolveAppVersion(raw) {
  if (typeof raw !== 'string') {
    return 'local build';
  }
  const trimmed = raw.trim();
  return trimmed || 'local build';
}

export const APP_VERSION = resolveAppVersion(import.meta.env?.VITE_APP_VERSION);
