// SPDX-License-Identifier: AGPL-3.0-or-later

export function getSafeNextPath(search) {
  const params = new URLSearchParams(search);
  const next = params.get('next');
  if (
    next &&
    next.startsWith('/') &&
    !next.startsWith('//') &&
    !next.includes('\\') &&
    !next.includes('\r') &&
    !next.includes('\n') &&
    next !== '/'
  ) {
    return next;
  }
  return null;
}

export function navigateAfterLogin(loc) {
  const nextPath = getSafeNextPath(loc.search);
  if (nextPath) {
    loc.replace(nextPath);
    return;
  }
  loc.reload();
}
