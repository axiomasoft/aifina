import canonicalize from 'canonicalize';

export function canonicalBody(value: object): string {
  const json = canonicalize(value);
  if (json === undefined) throw new TypeError('Expected JSON request body');
  return json;
}
