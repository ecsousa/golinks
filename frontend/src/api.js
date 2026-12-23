// SPDX-License-Identifier: AGPL-3.0-or-later

export class UnauthorizedError extends Error {
  constructor(oidcEnabled = false) {
    super('Unauthorized');
    this.name = 'UnauthorizedError';
    this.oidcEnabled = Boolean(oidcEnabled);
  }
}

async function parseJsonSafe(resp) {
  try {
    return await resp.json();
  } catch {
    return {};
  }
}

export async function getLinks() {
  const resp = await fetch('/a/getLinks', {
    method: 'GET',
    credentials: 'same-origin',
    headers: { Accept: 'application/json' },
  });
  const data = await parseJsonSafe(resp);
  if (resp.status === 401) {
    throw new UnauthorizedError(data.oidcEnabled);
  }
  if (!resp.ok) {
    throw new Error(data.error || `Failed to load links (${resp.status})`);
  }
  return {
    links: Array.isArray(data.links) ? data.links : [],
    tags: Array.isArray(data.tags) ? data.tags : [],
  };
}

export async function suggestLinks(keyword) {
  const resp = await fetch(
    `/a/suggestLinks?keyword=${encodeURIComponent(keyword)}`,
    {
      method: 'GET',
      credentials: 'same-origin',
      headers: { Accept: 'application/json' },
    }
  );
  const data = await parseJsonSafe(resp);
  if (resp.status === 401) {
    throw new UnauthorizedError(data.oidcEnabled);
  }
  if (!resp.ok) {
    throw new Error(data.error || `Failed to load suggestions (${resp.status})`);
  }
  return Array.isArray(data.suggestions) ? data.suggestions : [];
}

export async function login(secret) {
  const resp = await fetch('/a/login', {
    method: 'POST',
    credentials: 'same-origin',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ secret }),
  });
  const data = await parseJsonSafe(resp);
  if (!resp.ok) {
    throw new Error(data.error || 'Invalid secret.');
  }
  return data;
}

export async function saveLink({
  originalKey,
  originalTarget,
  key,
  target,
  tags = [],
}) {
  const resp = await fetch('/a/saveLink', {
    method: 'POST',
    credentials: 'same-origin',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ originalKey, originalTarget, key, target, tags }),
  });
  const data = await parseJsonSafe(resp);
  if (resp.status === 401) {
    throw new UnauthorizedError(data.oidcEnabled);
  }
  if (!resp.ok) {
    throw new Error(data.error || `Failed to save link (${resp.status})`);
  }
  return {
    links: Array.isArray(data.links) ? data.links : [],
    tags: Array.isArray(data.tags) ? data.tags : [],
  };
}

export async function deleteLink(key, target) {
  const resp = await fetch('/a/deleteLink', {
    method: 'POST',
    credentials: 'same-origin',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ key, target }),
  });
  const data = await parseJsonSafe(resp);
  if (resp.status === 401) {
    throw new UnauthorizedError(data.oidcEnabled);
  }
  if (!resp.ok) {
    throw new Error(data.error || `Failed to delete link (${resp.status})`);
  }
  return {
    links: Array.isArray(data.links) ? data.links : [],
    tags: Array.isArray(data.tags) ? data.tags : [],
  };
}

export async function getConfig() {
  const resp = await fetch('/a/getConfig', {
    method: 'GET',
    credentials: 'same-origin',
    headers: { Accept: 'application/json' },
  });
  const data = await parseJsonSafe(resp);
  if (resp.status === 401) {
    throw new UnauthorizedError(data.oidcEnabled);
  }
  if (!resp.ok) {
    throw new Error(data.error || `Failed to load settings (${resp.status})`);
  }
  return {
    fallbackSearchUrl:
      typeof data.fallbackSearchUrl === 'string' ? data.fallbackSearchUrl : '',
    fallbackSuggestionsUrl:
      typeof data.fallbackSuggestionsUrl === 'string'
        ? data.fallbackSuggestionsUrl
        : '',
  };
}

export async function saveConfig({
  fallbackSearchUrl,
  fallbackSuggestionsUrl = '',
}) {
  const resp = await fetch('/a/saveConfig', {
    method: 'POST',
    credentials: 'same-origin',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ fallbackSearchUrl, fallbackSuggestionsUrl }),
  });
  const data = await parseJsonSafe(resp);
  if (resp.status === 401) {
    throw new UnauthorizedError(data.oidcEnabled);
  }
  if (!resp.ok) {
    throw new Error(data.error || `Failed to save settings (${resp.status})`);
  }
  return {
    fallbackSearchUrl:
      typeof data.fallbackSearchUrl === 'string' ? data.fallbackSearchUrl : '',
    fallbackSuggestionsUrl:
      typeof data.fallbackSuggestionsUrl === 'string'
        ? data.fallbackSuggestionsUrl
        : '',
  };
}
