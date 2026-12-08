export function buildOpenSearchUrl(key, paramValue = '') {
  const query = paramValue ? `${key} ${paramValue}` : key;
  return `/?action=search&q=${encodeURIComponent(query)}`;
}
