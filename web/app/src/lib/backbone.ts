// Where vesperd is. Served by the portal (data-portal="1") or by vesperd itself,
// the page's own host. Opened from disk or the dev server: ?backbone=host:port,
// else the address used last, else 127.0.0.1:7878.

const KEY = 'vesper.backbone';

function stored(): string | null {
  try {
    return localStorage.getItem(KEY);
  } catch {
    return null;
  }
}

export function remember(address: string) {
  try {
    localStorage.setItem(KEY, address);
  } catch {
    /* private mode: nothing to remember */
  }
}

/** Served by the sign-in portal (it forwards everything to the user's vesperd). */
export function isPortal(doc: Document = document): boolean {
  return doc.documentElement.dataset.portal === '1';
}

/** The address (host:port, or a ws:// / wss:// URL) to dial. */
export function initialAddress(loc: Location = location, doc: Document = document, dev = import.meta.env.DEV): string {
  if (isPortal(doc)) return loc.host;
  const asked = new URLSearchParams(loc.search).get('backbone');
  if (asked) return asked;
  const servedByVesperd = (loc.protocol === 'http:' || loc.protocol === 'https:') && !dev;
  if (servedByVesperd) return stored() || loc.host;
  return stored() || `${loc.hostname || '127.0.0.1'}:7878`;
}

/** The WebSocket URL for `address`. */
export function wsUrl(address: string, loc: Location = location): string {
  if (/^wss?:\/\//.test(address)) return address;
  return `${loc.protocol === 'https:' ? 'wss' : 'ws'}://${address}`;
}

/** The HTTP base for `address` (for /api/…, /audio/…). Same origin: ''. */
export function httpBase(address: string, loc: Location = location): string {
  if (address === loc.host && (loc.protocol === 'http:' || loc.protocol === 'https:')) return '';
  return wsUrl(address, loc).replace(/^ws/, 'http');
}
