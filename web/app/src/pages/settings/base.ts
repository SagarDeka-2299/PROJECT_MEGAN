// The public base URL other agents and Twilio reach this vesperd at: behind
// the portal, the per-user URL it gives (`/portal/me` → base_url); served by
// vesperd itself, this page's origin; else the address the app dials.

import { useEffect, useState } from 'react';
import { api } from '../../lib/api';
import { connection, useConnection } from '../../lib/connection';

let portalBase: string | null | undefined;

/** The base URL to suggest (no trailing slash), and where it came from. */
export function useSuggestedBase(): { url: string; from: 'portal' | 'origin' | 'address' } {
  const portal = useConnection((s) => s.portal);
  const address = useConnection((s) => s.address);
  const [fromPortal, setFromPortal] = useState<string | null | undefined>(portalBase);
  useEffect(() => {
    if (!portal || portalBase !== undefined) return;
    api
      .portalMe()
      .then((me) => {
        portalBase = me.base_url ? me.base_url.replace(/\/+$/, '') : null;
        setFromPortal(portalBase);
      })
      .catch(() => {
        portalBase = null;
        setFromPortal(null);
      });
  }, [portal]);
  if (portal && fromPortal) return { url: fromPortal, from: 'portal' };
  if (connection.http === '' && typeof location !== 'undefined') return { url: location.origin, from: 'origin' };
  return { url: `http://${address.replace(/^wss?:\/\//, '')}`.replace(/\/+$/, ''), from: 'address' };
}

/** `public_url` if set, else the suggestion. */
export const baseOf = (publicUrl: string, suggested: string) => (publicUrl.trim() || suggested).replace(/\/+$/, '');
