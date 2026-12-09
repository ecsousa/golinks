export function buildOpenSearchUrl(key, paramValue = '') {
  const query = paramValue ? `${key} ${paramValue}` : key;
  return `/g?q=${encodeURIComponent(query)}`;
}
