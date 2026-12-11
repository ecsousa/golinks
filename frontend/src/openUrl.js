// SPDX-License-Identifier: AGPL-3.0-or-later

export function buildOpenSearchUrl(key, paramValue = '') {
  const query = paramValue ? `${key} ${paramValue}` : key;
  return `/g?q=${encodeURIComponent(query)}`;
}
