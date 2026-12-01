// `castle serve --tailscale`: which listener served the page, the one-time
// code a pairing link carries, and QR codes for those links.

import {encode} from 'uqr';

export type Access = 'local' | 'tailnet';

/** The listener that served this page, as index.html's `castle-access` tag says. */
export function access(doc: Pick<Document, 'querySelector'> = document): Access {
  const meta = doc.querySelector('meta[name="castle-access"]');
  return meta?.getAttribute('content') === 'tailnet' ? 'tailnet' : 'local';
}

/**
 * The code in a pairing link, `/pair#code=…`. It is in the fragment, which
 * never reaches a server, and opening the link alone does not use it up.
 */
export function codeFromUrl(pathname: string, hash: string): string | null {
  if (pathname !== '/pair') return null;
  const match = /^#code=([0-9A-Za-z-]{1,32})$/.exec(hash);
  return match ? match[1] : null;
}

/** `ABCDEFGHJK` as `ABCDE-FGHJK`, as castle prints codes. */
export function groupCode(code: string): string {
  const plain = code.replace(/[\s-]/g, '').toUpperCase();
  if (plain.length < 2) return plain;
  const half = Math.floor(plain.length / 2);
  return `${plain.slice(0, half)}-${plain.slice(half)}`;
}

/** A QR code of `text`: its width in modules, and an SVG path of its dark ones. */
export function qrPath(text: string): {size: number; path: string} {
  const {data} = encode(text, {ecc: 'M', border: 2});
  const parts: string[] = [];
  data.forEach((row, y) =>
    row.forEach((dark, x) => {
      if (dark) parts.push(`M${x} ${y}h1v1h-1z`);
    }),
  );
  return {size: data.length, path: parts.join('')};
}
