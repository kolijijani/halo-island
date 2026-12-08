#!/usr/bin/env node
// Halo Island license server (MIT): an internal admin portal that makes
// Halo Pro and trial Pro keys, and the redemption API the app asks.
// The contract is docs/licenses.md. Node 20+, no dependencies.
//
// Two listeners:
// - admin (always): the portal. It binds only to a Tailscale address
//   (100.64.0.0/10, fd7a:115c:a1e0::/48) or loopback (for `tailscale serve`),
//   refuses to start on any other, and answers only peers from those ranges.
//   An admin token (LICENSE_ADMIN_TOKEN) signs in; sessions are cookies with
//   a CSRF token; failed sign-ins are rate-limited; every action is audited.
// - redeem (off unless --redeem-host is given): POST /api/redeem and
//   /api/status for the app. Where it listens is a deployment decision.
//
// Keys: a code (HALO-XXXXX-XXXXX-XXXXX-XXXXX, 100 random bits), found by its
// SHA-256 and kept sealed with a key derived from the signing key, so the
// portal can show it again and licenses.json alone gives nothing away. A
// license is one seat: one install at a time. Redeeming it on another
// install moves the seat there (the `seat` number goes up) and the install
// it left reads `revoked` from /api/status. Each redemption gives a license
// token signed with the server's P-256 key, which the app verifies offline
// against the public keys built into it. The private key lives in a file
// outside the repository (--key, mode 0600), never in git or the app.
// The server never logs a code, a token, the admin token or a key.

import http from 'node:http';
import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import net from 'node:net';
import { fileURLToPath } from 'node:url';

export const LIMITS = Object.freeze({
  bodyMax: 8 * 1024,
  sessionMs: 8 * 3600_000,
  loginFailures: 5, // per address per window
  loginWindowMs: 15 * 60_000,
  redeemPerMinute: 10, // per address
  redeemGlobalPerMinute: 300,
  keysPerBatch: 50,
  maxDays: 3650,
  redeemWindowDays: 90, // a code not redeemed by then lapses
  noteMax: 120,
});

const CODE_ALPHABET = 'ABCDEFGHJKMNPQRSTUVWXYZ23456789'; // no 0/O, 1/I/L
const CODE_RE = /^HALO(-[A-Z2-9]{5}){4}$/;
const DEVICE_RE = /^[0-9a-f]{64}$/;
const LIC_RE = /^[0-9a-f]{32}$/;

const SECURITY_HEADERS = [
  ['Content-Security-Policy', "default-src 'none'; style-src 'self'; script-src 'self'; font-src 'self'; img-src 'self'; manifest-src 'self'; form-action 'self'; base-uri 'none'; frame-ancestors 'none'"],
  ['Referrer-Policy', 'no-referrer'],
  ['X-Content-Type-Options', 'nosniff'],
  ['Cache-Control', 'no-store'],
];

// ---------- addresses ----------

/** Whether `addr` is loopback or in Tailscale's ranges (IPv4-mapped too). */
export function isTailnetOrLoopback(addr) {
  if (typeof addr !== 'string' || !addr) return false;
  let a = addr.toLowerCase();
  if (a.startsWith('::ffff:') && net.isIPv4(a.slice(7))) a = a.slice(7);
  if (net.isIPv4(a)) {
    const [p, q] = a.split('.').map(Number);
    return p === 127 || (p === 100 && q >= 64 && q <= 127);
  }
  if (net.isIPv6(a)) {
    if (a === '::1') return true;
    const full = expandV6(a);
    return full.startsWith('fd7a:115c:a1e0:');
  }
  return false;
}

function expandV6(a) {
  const [head, tail = ''] = a.split('::');
  const h = head ? head.split(':') : [];
  const t = tail ? tail.split(':') : [];
  const mid = Array(8 - h.length - t.length).fill('0');
  return [...h, ...(a.includes('::') ? mid : []), ...t].map((x) => x.padStart(4, '0')).join(':');
}

// ---------- keys and tokens ----------

const b64u = (buf) => Buffer.from(buf).toString('base64url');
const sha256hex = (s) => crypto.createHash('sha256').update(s).digest('hex');

/** A new redeem code: 20 symbols of 31, about 99 bits. */
export function newCode() {
  const out = [];
  while (out.length < 20) {
    const b = crypto.randomBytes(32);
    for (const x of b) {
      // Rejection sampling keeps every symbol equally likely.
      if (x < 248 && out.length < 20) out.push(CODE_ALPHABET[x % 31]);
    }
  }
  return 'HALO-' + [0, 5, 10, 15].map((i) => out.slice(i, i + 5).join('')).join('-');
}

/** A typed code as stored: spaces gone, upper case. */
export function normalizeCode(s) {
  return String(s ?? '').replace(/\s+/g, '').toUpperCase();
}

export const codeHash = (code) => sha256hex('halo-license/1 code\n' + normalizeCode(code));

/** The key that seals codes at rest: derived from the signing key, so a copy of licenses.json alone opens nothing. */
export function codeKey(privateKey) {
  return crypto.createHash('sha256').update('halo-license/1 codes\n' + privateKey.export({ format: 'jwk' }).d).digest();
}

/** `code` sealed with AES-256-GCM: `v1.<iv|tag|ciphertext>` (base64url). */
export function sealCode(key, code) {
  const iv = crypto.randomBytes(12);
  const c = crypto.createCipheriv('aes-256-gcm', key, iv);
  const ct = Buffer.concat([c.update(code, 'utf8'), c.final()]);
  return 'v1.' + b64u(Buffer.concat([iv, c.getAuthTag(), ct]));
}

/** A sealed code opened, or null (another signing key, or tampered with). */
export function openCode(key, sealed) {
  try {
    const b = Buffer.from(String(sealed).slice(3), 'base64url');
    const d = crypto.createDecipheriv('aes-256-gcm', key, b.subarray(0, 12));
    d.setAuthTag(b.subarray(12, 28));
    return Buffer.concat([d.update(b.subarray(28)), d.final()]).toString('utf8');
  } catch {
    return null;
  }
}

/** The key's id: the first 16 hex digits of its public point's SHA-256 (as the update keys). */
export function keyId(publicKey) {
  return sha256hex(publicPoint(publicKey)).slice(0, 16);
}

/** The uncompressed P-256 point (04 X Y). */
export function publicPoint(publicKey) {
  const jwk = publicKey.export({ format: 'jwk' });
  return Buffer.concat([Buffer.from([4]), Buffer.from(jwk.x, 'base64url'), Buffer.from(jwk.y, 'base64url')]);
}

/**
 * A license token: `HL1.<payload>.<signature>`, both base64url; the
 * signature is ECDSA P-256 over SHA-256 of `HL1.<payload>` (r || s, 64 bytes).
 */
export function signToken(privateKey, grant) {
  const payload = b64u(JSON.stringify(grant));
  const msg = 'HL1.' + payload;
  const sig = crypto.sign('sha256', Buffer.from(msg), { key: privateKey, dsaEncoding: 'ieee-p1363' });
  return msg + '.' + b64u(sig);
}

// ---------- the store ----------

/** Licenses on disk: one JSON file, written whole and renamed into place. */
export class Store {
  constructor(dir) {
    this.dir = dir;
    this.file = path.join(dir, 'licenses.json');
    this.auditFile = path.join(dir, 'audit.jsonl');
    fs.mkdirSync(dir, { recursive: true, mode: 0o700 });
    this.data = fs.existsSync(this.file) ? JSON.parse(fs.readFileSync(this.file, 'utf8')) : { licenses: [] };
  }

  save() {
    const tmp = this.file + '.tmp';
    fs.writeFileSync(tmp, JSON.stringify(this.data, null, 1), { mode: 0o600 });
    fs.renameSync(tmp, this.file);
  }

  /** One audit line. Never a code, a token or a secret: ids and hash prefixes only. */
  audit(event) {
    const line = JSON.stringify({ at: new Date().toISOString(), ...event }) + '\n';
    fs.appendFileSync(this.auditFile, line, { mode: 0o600 });
  }

  auditTail(n = 200) {
    if (!fs.existsSync(this.auditFile)) return [];
    const lines = fs.readFileSync(this.auditFile, 'utf8').trim().split('\n').filter(Boolean);
    return lines.slice(-n).map((l) => JSON.parse(l)).reverse();
  }

  byHash(h) {
    return this.data.licenses.find((l) => l.code_sha256 === h);
  }

  byId(id) {
    return this.data.licenses.find((l) => l.id === id);
  }
}

/** A license's state at `now` (ms). */
export function stateOf(l, now) {
  if (l.revoked_at) return 'revoked';
  if (!l.redeemed_at) return now > l.redeem_by ? 'lapsed' : 'unused';
  if (l.expires_at && now >= l.expires_at) return 'expired';
  return 'active';
}

function syncLicenseToD1(l) {
  const acct = process.env.CF_ACCOUNT_ID || process.env.CLOUDFLARE_ACCOUNT_ID;
  const tok = process.env.CF_API_TOKEN || process.env.CLOUDFLARE_API_TOKEN;
  const db = process.env.CF_D1_ID;
  if (!acct || !tok || !db) return;
  const known = JSON.stringify(Array.isArray(l.known_devices) ? l.known_devices : []);
  fetch(`https://api.cloudflare.com/client/v4/accounts/${acct}/d1/database/${db}/query`, {
    method: 'POST',
    headers: { Authorization: `Bearer ${tok}`, 'Content-Type': 'application/json' },
    body: JSON.stringify({
      sql: 'INSERT INTO licenses (id, code_hash, kind, days, created_at, revoked_at, redeemed_at, expires_at, seat, device_sha256, device_name, last_seen_at, known_devices, note) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) ON CONFLICT(id) DO UPDATE SET revoked_at = excluded.revoked_at, note = excluded.note',
      params: [
        l.id, l.code_sha256, l.kind, l.days ?? null, l.created_at,
        l.revoked_at ?? null, l.redeemed_at ?? null, l.expires_at ?? null,
        Number(l.seat ?? 0), l.device_sha256 ?? null, l.device_name ?? null,
        l.last_seen_at ?? null, known, l.note ?? null,
      ],
    }),
  }).catch((err) => console.error('D1 sync failed:', err?.message || err));
}

/** Make `count` keys. Returns the codes; with `sealKey`, each is kept sealed so the portal can show it again. */
export function makeKeys(store, { kind, days, count, note, actor, sealKey }, now = Date.now()) {
  if (!['pro', 'trial'].includes(kind)) throw new UserError('Pick Pro or trial Pro.');
  const d = days === '' || days == null ? null : Number(days);
  if (kind === 'trial' && d == null) throw new UserError('A trial needs a length in days.');
  if (d != null && (!Number.isInteger(d) || d < 1 || d > LIMITS.maxDays)) throw new UserError(`Days: a whole number from 1 to ${LIMITS.maxDays}.`);

  const n = Number(count);
  if (!Number.isInteger(n) || n < 1 || n > LIMITS.keysPerBatch) throw new UserError(`How many: 1 to ${LIMITS.keysPerBatch}.`);
  const cleanNote = String(note ?? '').replace(/[\u0000-\u001f\u007f]/g, ' ').slice(0, LIMITS.noteMax);
  const codes = [];
  for (let i = 0; i < n; i++) {
    const code = newCode();
    const l = {
      id: crypto.randomBytes(16).toString('hex'),
      code_sha256: codeHash(code),
      code_sealed: sealKey ? sealCode(sealKey, code) : null,
      kind,
      days: d,
      note: cleanNote,
      created_at: now,
      created_by: actor,
      redeem_by: now + LIMITS.redeemWindowDays * 86_400_000,
      redeemed_at: null,
      device_sha256: null, // the install holding the seat now
      seat: 0, // goes up each time the seat moves to another install
      expires_at: null,
      revoked_at: null,
    };
    store.data.licenses.push(l);
    syncLicenseToD1(l);
    codes.push({ id: l.id, code });
  }
  store.save();
  store.audit({ action: 'create', actor, kind, days: d, count: n, ids: codes.map((c) => c.id) });
  return codes;
}

export function revoke(store, id, actor, now = Date.now()) {
  const l = store.byId(id);
  if (!l) throw new UserError('No such license.');
  if (!l.revoked_at) {
    l.revoked_at = now;
    store.save();
    syncLicenseToD1(l);
  }
  store.audit({ action: 'revoke', actor, id });
}

export function updateNote(store, id, note, actor) {
  const l = store.byId(id);
  if (!l) throw new UserError('No such license.');
  l.note = String(note ?? '').replace(/[\u0000-\u001f\u007f]/g, ' ').slice(0, LIMITS.noteMax);
  store.save();
  syncToD1(l);
  store.audit({ action: 'edit_note', actor, id });
}

/**
 * Redeem `code` for the install `device` (the SHA-256 of its own random id).
 * One seat: the install holding it asking again gets its license again (a
 * reinstall); another install takes the seat, and the one it left reads
 * `revoked` at its next /api/status. Fails closed.
 */
export function redeem(store, privateKey, kid, { code, device }, now = Date.now()) {
  const c = normalizeCode(code);
  if (!CODE_RE.test(c) || !DEVICE_RE.test(String(device ?? ''))) return { status: 400, body: { error: 'malformed' } };
  const l = store.byHash(codeHash(c));
  if (!l) return { status: 404, body: { error: 'unknown_code' } };
  const state = stateOf(l, now);
  if (state === 'revoked') return { status: 403, body: { error: 'revoked' } };
  if (state === 'lapsed') return { status: 410, body: { error: 'lapsed' } };
  if (state === 'expired') return { status: 410, body: { error: 'expired' } };
  if (!l.redeemed_at) {
    l.redeemed_at = now;
    l.device_sha256 = device;
    l.seat = 1;
    l.expires_at = l.days == null ? null : now + l.days * 86_400_000;
    store.save();
    store.audit({ action: 'redeem', id: l.id, kind: l.kind });
  } else if (l.device_sha256 !== device) {
    // The seat moves; the days keep counting from the first redemption.
    l.device_sha256 = device;
    l.seat = (l.seat ?? 0) + 1;
    store.save();
    store.audit({ action: 'seat_move', id: l.id, kind: l.kind });
  } else {
    store.audit({ action: 'reissue', id: l.id });
  }
  const grant = { v: 1, kid, lic: l.id, kind: l.kind, iat: Math.floor(now / 1000), exp: l.expires_at ? Math.floor(l.expires_at / 1000) : null, dev: device, seat: l.seat ?? 0, ...(l.note ? { note: l.note } : {}) };
  return { status: 200, body: { token: signToken(privateKey, grant), kind: l.kind, exp: grant.exp } };
}

/** Whether a license still stands for this install: the app asks once a day. `seat`: its token's (optional). */
export function status(store, { lic, device, seat }, now = Date.now()) {
  if (!LIC_RE.test(String(lic ?? '')) || !DEVICE_RE.test(String(device ?? ''))) return { status: 400, body: { error: 'malformed' } };
  if (seat !== undefined && !(Number.isInteger(seat) && seat >= 0)) return { status: 400, body: { error: 'malformed' } };
  const l = store.byId(lic);
  // Unknown, another install's, or a seat since moved on: said as revoked, so nothing is learned.
  if (!l || l.device_sha256 !== device || (seat !== undefined && seat !== (l.seat ?? 0))) return { status: 200, body: { state: 'revoked' } };
  return { status: 200, body: { state: stateOf(l, now) } };
}

export class UserError extends Error {}

// ---------- rate limits ----------

export class Limiter {
  constructor(max, windowMs) {
    this.max = max;
    this.windowMs = windowMs;
    this.hits = new Map();
  }

  /** Count one at `now`; whether it is still within the limit. */
  take(key, now = Date.now()) {
    const list = (this.hits.get(key) ?? []).filter((t) => now - t < this.windowMs);
    list.push(now);
    this.hits.set(key, list);
    if (this.hits.size > 50_000) this.hits.delete(this.hits.keys().next().value);
    return list.length <= this.max;
  }

  count(key, now = Date.now()) {
    return (this.hits.get(key) ?? []).filter((t) => now - t < this.windowMs).length;
  }

  clear(key) {
    this.hits.delete(key);
  }
}

// ---------- HTTP ----------

function send(res, status, body, headers = {}) {
  for (const [k, v] of SECURITY_HEADERS) res.setHeader(k, v);
  for (const [k, v] of Object.entries(headers)) res.setHeader(k, v);
  if (typeof body === 'object' && !Buffer.isBuffer(body)) {
    res.setHeader('Content-Type', 'application/json; charset=utf-8');
    body = JSON.stringify(body);
  }
  res.writeHead(status);
  res.end(body);
}

function readBody(req) {
  return new Promise((resolve, reject) => {
    let size = 0;
    const parts = [];
    req.on('data', (c) => {
      size += c.length;
      if (size > LIMITS.bodyMax) {
        reject(new UserError('too large'));
        req.destroy();
      } else parts.push(c);
    });
    req.on('end', () => resolve(Buffer.concat(parts).toString('utf8')));
    req.on('error', reject);
  });
}

const esc = (s) => String(s ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c]);

function cookies(req) {
  const out = {};
  for (const part of String(req.headers.cookie ?? '').split(';')) {
    const i = part.indexOf('=');
    if (i > 0) out[part.slice(0, i).trim()] = part.slice(i + 1).trim();
  }
  return out;
}

// Admin assets are versioned in their URLs and cached for a year: bump
// ASSET_V whenever CSS, JS or the fonts change. Pages stay no-store (codes).
const ASSET_V = 5;
const CACHE_LONG = 'public, max-age=31536000, immutable';
const FONTS = ['outfit-400.woff2', 'outfit-600.woff2'];

const ICON_SVG = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"><rect x="4.7" y="4.7" width="90.6" height="90.6" rx="20.27" fill="#0C0D10"/><rect x="33.01" y="34.9" width="15.1" height="30.2" rx="7.55" fill="#F2F3F5"/><rect x="51.89" y="34.9" width="15.1" height="30.2" rx="7.55" fill="#F2F3F5"/></svg>`;
const MANIFEST = JSON.stringify({
  name: 'Halo Pro keys',
  short_name: 'Halo Keys',
  start_url: '/',
  display: 'standalone',
  background_color: '#0C0D10',
  theme_color: '#0C0D10',
  icons: [{ src: '/icon.svg', sizes: 'any', type: 'image/svg+xml', purpose: 'any maskable' }],
});

// Anti-slop Halo Diorama day/night palette with PC Web + Mobile PWA layout.
const CSS = `@font-face{font-family:Outfit;font-weight:400;font-display:swap;src:url(/fonts/outfit-400.woff2?v=${ASSET_V}) format("woff2")}
@font-face{font-family:Outfit;font-weight:600;font-display:swap;src:url(/fonts/outfit-600.woff2?v=${ASSET_V}) format("woff2")}
:root{color-scheme:light dark;--bg:#F5F5F3;--surface:#FFFFFF;--surface-2:#EFEFED;--hover:#F8F8F6;--ink:#111214;--muted:#64676E;--border:#E2E3DF;--border-strong:#C9CBC5;
--tile:#111214;--eyes:#FFFFFF;--primary:#4C58A8;--primary-ink:#FFFFFF;
--green:#2B6E3F;--blue:#3B4C99;--amber:#8F6408;--orange:#A34E14;--red:#B4322A;
--shadow-sm:0 1px 2px rgba(17,18,20,.04);--shadow-md:0 4px 12px rgba(17,18,20,.06);
--mono:ui-monospace,"Cascadia Mono",Menlo,Consolas,monospace}
@media (prefers-color-scheme:dark){:root:not([data-mode="light"]){--bg:#0C0D10;--surface:#14161B;--surface-2:#1B1E25;--hover:#191C23;--ink:#F2F3F5;--muted:#8B909B;--border:#242730;--border-strong:#373B47;
--tile:#F2F3F5;--eyes:#0C0D10;--primary:#E9AE3A;--primary-ink:#14161F;
--green:#58C773;--blue:#78A9FF;--amber:#F0C65A;--orange:#E89B4B;--red:#F2685E;
--shadow-sm:0 1px 2px rgba(0,0,0,.25);--shadow-md:0 6px 18px rgba(0,0,0,.35)}}
:root[data-mode="dark"]{color-scheme:dark;--bg:#0C0D10;--surface:#14161B;--surface-2:#1B1E25;--hover:#191C23;--ink:#F2F3F5;--muted:#8B909B;--border:#242730;--border-strong:#373B47;
--tile:#F2F3F5;--eyes:#0C0D10;--primary:#E9AE3A;--primary-ink:#14161F;
--green:#58C773;--blue:#78A9FF;--amber:#F0C65A;--orange:#E89B4B;--red:#F2685E;
--shadow-sm:0 1px 2px rgba(0,0,0,.25);--shadow-md:0 6px 18px rgba(0,0,0,.35)}
:root[data-mode="light"]{color-scheme:light}
*{box-sizing:border-box}
html,body{margin:0;padding:0;min-height:100%;background:var(--bg);color:var(--ink);font:400 14.5px/21px Outfit,system-ui,-apple-system,sans-serif;-webkit-font-smoothing:antialiased;font-variant-numeric:tabular-nums}
code,.mono,textarea{font-family:var(--mono)}
button,input,select,textarea{font:inherit;color:inherit}
a{color:inherit;text-decoration:none}
:focus-visible{outline:2px solid var(--primary);outline-offset:2px}
.hidden{display:none!important}
.muted{color:var(--muted)}
.topbar{position:sticky;top:0;z-index:50;background:color-mix(in srgb,var(--bg) 90%,transparent);backdrop-filter:blur(10px);border-bottom:1px solid var(--border)}
.topbar-in{max-width:1100px;margin:0 auto;padding:0 24px;height:58px;display:grid;grid-template-columns:1fr auto 1fr;align-items:center;gap:16px}
.brand{display:inline-flex;align-items:center;gap:10px;font-weight:600;font-size:15px;justify-self:start}
.mark{width:26px;height:26px;display:block;flex:none}.mark .tile{fill:var(--tile)}.mark rect:not(.tile){fill:var(--eyes)}
.seg-nav{display:inline-flex;padding:3px;border-radius:999px;background:var(--surface-2);border:1px solid var(--border)}
.seg-nav a{color:var(--muted);padding:6px 16px;border-radius:999px;font-size:13.5px;font-weight:600;transition:background .12s,color .12s}
.seg-nav a:hover{color:var(--ink)}.seg-nav a[aria-current]{background:var(--surface);color:var(--ink);box-shadow:var(--shadow-sm)}
.top-right{display:flex;align-items:center;gap:8px;justify-self:end}.top-right form{margin:0}
.icon-btn{width:34px;height:34px;border-radius:999px;border:1px solid var(--border);background:var(--surface);color:var(--muted);display:grid;place-items:center;cursor:pointer}
.icon-btn:hover{color:var(--ink);border-color:var(--border-strong)}
.text-btn{height:34px;padding:0 13px;border-radius:999px;border:1px solid var(--border);background:var(--surface);color:var(--muted);font-size:13px;font-weight:600;cursor:pointer;display:inline-flex;align-items:center;gap:6px}
.text-btn:hover{color:var(--ink);border-color:var(--border-strong)}
.shell{max-width:1100px;margin:0 auto;padding:0 24px 64px}
.head-row{display:flex;align-items:flex-end;justify-content:space-between;gap:16px;padding:24px 0 18px;flex-wrap:wrap}
.head-row h1{margin:0;font-size:26px;line-height:32px;font-weight:600;letter-spacing:-.02em}
.sub{color:var(--muted);font-size:13.5px;margin-top:4px;display:flex;align-items:center;gap:12px;flex-wrap:wrap}
.dot-tag{display:inline-flex;align-items:center;gap:6px;font-size:12.5px}
.dot-tag i{width:6px;height:6px;border-radius:50%;background:var(--green);display:inline-block}
.dot-tag.warn i{background:var(--red)}.dot-tag.idle i{background:var(--muted)}
.head-acts{display:flex;align-items:center;gap:8px;flex-wrap:wrap}.head-acts form{margin:0}
.btn-primary{height:38px;padding:0 16px;border:0;border-radius:999px;background:var(--primary);color:var(--primary-ink);font-size:13.5px;font-weight:600;cursor:pointer;display:inline-flex;align-items:center;gap:6px;white-space:nowrap}
.btn-primary:hover{filter:brightness(1.06)}
.btn-ghost{height:30px;padding:0 11px;border-radius:999px;border:1px solid var(--border);background:transparent;color:var(--ink);font-size:12.5px;font-weight:600;cursor:pointer;display:inline-flex;align-items:center;gap:5px;white-space:nowrap}
.btn-ghost:hover{border-color:var(--border-strong);background:var(--surface-2)}
.btn-danger{height:28px;padding:0 11px;border:0;border-radius:999px;background:var(--red);color:#fff;font-size:12px;font-weight:600;cursor:pointer;white-space:nowrap}
.error{background:color-mix(in srgb,var(--red) 11%,transparent);color:var(--red);border:1px solid color-mix(in srgb,var(--red) 36%,transparent);border-radius:10px;padding:10px 14px;font-size:13.5px;font-weight:600;margin:0 0 16px}
.secret-box{background:var(--surface);border:1px solid var(--border-strong);border-left:3px solid var(--primary);border-radius:12px;padding:16px 18px;margin-bottom:18px;box-shadow:var(--shadow-sm)}
.secret-head{display:flex;align-items:center;justify-content:space-between;gap:12px;flex-wrap:wrap}
.secret-head h2{margin:0;font-size:15.5px;display:flex;align-items:center;gap:7px}.secret-head svg{width:17px;height:17px;color:var(--primary)}
.secret-list{display:grid;gap:8px;margin-top:12px}
.secret-item{display:flex;align-items:center;justify-content:space-between;gap:12px;flex-wrap:wrap;padding:10px 12px;border-radius:8px;background:var(--surface-2)}
.secret-item code{font-size:17px;font-weight:600;letter-spacing:.04em;user-select:all;overflow-wrap:anywhere}
.copy-acts{display:flex;gap:6px;flex-wrap:wrap}
.drawer{background:var(--surface);border:1px solid var(--border);border-radius:16px;padding:20px;margin-bottom:18px;box-shadow:var(--shadow-sm)}
.drawer-grid{display:grid;grid-template-columns:130px 110px 90px 1fr auto;gap:10px;align-items:end}
label.fld{display:grid;gap:5px;font-size:12px;font-weight:600;color:var(--muted)}
.inp,textarea{width:100%;height:38px;padding:0 11px;border-radius:8px;border:1px solid var(--border);background:var(--bg);color:var(--ink);font-size:14px}
textarea{height:auto;padding:10px;resize:vertical}
.inp:focus,textarea:focus{border-color:var(--primary);outline:none}
.day-chips{display:flex;gap:6px;flex-wrap:wrap;margin-top:10px;align-items:center}
.chip{height:26px;padding:0 10px;border-radius:999px;border:1px solid var(--border);background:var(--surface-2);color:var(--muted);font-size:12px;font-weight:600;cursor:pointer}
.chip:hover{color:var(--ink);border-color:var(--border-strong)}
.policy{margin:10px 0 0;font-size:12.5px;color:var(--muted);line-height:1.5}
.controls{display:flex;align-items:center;justify-content:space-between;gap:10px;margin-bottom:14px;flex-wrap:wrap}
.search-bar{display:flex;align-items:center;gap:8px;flex:1 1 280px;max-width:480px}
.search-wrap{position:relative;flex:1}
.search-icon{position:absolute;left:12px;top:50%;transform:translateY(-50%);color:var(--muted);pointer-events:none;width:15px;height:15px}
.search-inp{width:100%;height:38px;padding:0 34px 0 36px;border-radius:999px;border:1px solid var(--border);background:var(--surface);color:var(--ink);font-size:13.5px;box-shadow:var(--shadow-sm)}
.search-inp:focus{border-color:var(--border-strong);outline:none}
.search-clr{position:absolute;right:8px;top:50%;transform:translateY(-50%);border:0;background:var(--surface-2);color:var(--muted);width:20px;height:20px;border-radius:50%;cursor:pointer;display:grid;place-items:center;font-size:13px;line-height:1}
.sort-sel{height:38px;padding:0 12px;border-radius:999px;border:1px solid var(--border);background:var(--surface);color:var(--ink);font-size:13px;box-shadow:var(--shadow-sm);cursor:pointer}
.pills{display:flex;align-items:center;gap:6px;flex-wrap:wrap}
.pill{height:32px;padding:0 11px;border-radius:999px;border:1px solid var(--border);background:var(--surface);color:var(--muted);font-size:12.5px;font-weight:600;cursor:pointer;display:inline-flex;align-items:center;gap:6px}
.pill:hover{color:var(--ink);border-color:var(--border-strong)}
.pill.on{background:var(--ink);color:var(--bg);border-color:var(--ink)}
.pill b{opacity:.75;font-size:11.5px}.pill.on b{opacity:1}
.badge{display:inline-flex;align-items:center;gap:6px;border-radius:999px;padding:2px 9px;font-size:12px;font-weight:600;color:var(--c,var(--muted));background:color-mix(in srgb,var(--c,var(--muted)) 13%,transparent);white-space:nowrap}
.badge::before{content:"";width:6px;height:6px;border-radius:50%;background:currentColor}
.s-active,.a-create,.a-redeem,.a-reissue{--c:var(--green)}.s-unused,.a-seat_move,.a-edit_note{--c:var(--blue)}
.s-expired,.a-view_key{--c:var(--amber)}.s-lapsed,.a-login,.a-logout{--c:var(--muted)}
.s-revoked,.a-login_failed,.a-login_blocked{--c:var(--red)}.a-revoke{--c:var(--orange)}
.list{display:grid;gap:8px}
.row-card{background:var(--surface);border:1px solid var(--border);border-radius:12px;padding:13px 16px;display:grid;grid-template-columns:36px 116px 96px minmax(0,1.3fr) 165px auto;gap:14px;align-items:center;box-shadow:var(--shadow-sm);transition:border-color .12s}
.row-card:hover{border-color:var(--border-strong)}
.tier-tag{width:34px;height:34px;border-radius:9px;display:grid;place-items:center;font-size:11.5px;font-weight:600;border:1px solid var(--border);background:var(--surface-2);color:var(--ink)}
.tier-tag.pro{border-color:color-mix(in srgb,var(--primary) 35%,var(--border));color:var(--primary)}
.cell-id code{font-size:13.5px;font-weight:600}
.cell-sub{font-size:12px;color:var(--muted);margin-top:2px}
.cell-note{font-size:14px;font-weight:600;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
.cell-seat{font-size:12.5px;color:var(--muted)}.cell-seat code{color:var(--ink);font-size:12px}
.acts{display:flex;align-items:flex-start;justify-content:flex-end;gap:6px;flex-wrap:wrap}.acts form{margin:0}
.acts details summary{list-style:none}.acts details summary::-webkit-details-marker{display:none}
.acts details.rev[open] summary{border-color:var(--red);color:var(--red)}
.acts details form{display:grid;gap:6px;justify-items:end;margin-top:6px;font-size:12px}
.note-pop{display:flex!important;gap:6px;align-items:center;margin-top:6px}
.note-pop input{height:30px;width:190px;font-size:12.5px;padding:0 9px}
.audit-card{background:var(--surface);border:1px solid var(--border);border-radius:12px;padding:12px 16px;display:grid;grid-template-columns:132px minmax(0,1fr) 180px 160px;gap:14px;align-items:center;box-shadow:var(--shadow-sm)}
.audit-lic{overflow-wrap:anywhere;font-size:12.5px}
.empty{text-align:center;padding:38px 20px;color:var(--muted);background:var(--surface);border:1px dashed var(--border);border-radius:12px}
.login-wrap{min-height:100vh;display:grid;place-items:center;padding:24px;position:relative}
.login-theme{position:absolute;top:18px;right:18px}
.login-card{width:min(360px,100%);background:var(--surface);border:1px solid var(--border);border-radius:16px;padding:30px 26px;box-shadow:var(--shadow-md)}
.login-card .mark{width:42px;height:42px;margin-bottom:14px}
.login-card h1{margin:0 0 4px;font-size:22px;font-weight:600}
.login-card form{display:grid;gap:14px;margin-top:18px}
.login-card .btn-primary{width:100%;justify-content:center}
.pwa-bar{display:none}
@media (max-width:780px){
.topbar-in{grid-template-columns:1fr auto;padding:0 16px;height:54px}
.seg-nav,.top-right .text-btn{display:none}
.shell{padding:0 14px calc(84px + env(safe-area-inset-bottom))}
.drawer-grid{grid-template-columns:1fr 1fr}.drawer-grid .span2{grid-column:1/-1}
.row-card{grid-template-columns:36px 1fr auto;grid-template-areas:"tier id badge" "note note note" "seat seat acts";gap:10px 12px;padding:14px}
.tier-tag{grid-area:tier}.cell-id{grid-area:id}.cell-badge{grid-area:badge;justify-self:end}
.cell-note-wrap{grid-area:note}.cell-note{white-space:normal}.cell-seat{grid-area:seat}.acts{grid-area:acts}
.audit-card{grid-template-columns:1fr auto;gap:6px 10px}
.pwa-bar{position:fixed;left:0;right:0;bottom:0;z-index:60;display:grid;grid-template-columns:repeat(3,1fr);background:var(--surface);border-top:1px solid var(--border);padding:6px 10px calc(8px + env(safe-area-inset-bottom))}
.pwa-bar a,.pwa-bar button{border:0;background:transparent;color:var(--muted);display:grid;justify-items:center;padding:8px 4px;font-size:12px;font-weight:600;cursor:pointer;width:100%}
.pwa-bar a[aria-current]{color:var(--ink)}
.pwa-bar form{margin:0}
}`;

const ADMIN_JS = `(() => {
  const root = document.documentElement;
  const metaTheme = document.querySelector('meta[name="theme-color"]');
  const saved = localStorage.getItem('halo_portal_mode');
  const prefersDark = () => window.matchMedia && window.matchMedia('(prefers-color-scheme: dark)').matches;
  const currentMode = () => root.getAttribute('data-mode') || (prefersDark() ? 'dark' : 'light');
  const applyMode = (m) => {
    root.setAttribute('data-mode', m);
    if (metaTheme) metaTheme.setAttribute('content', m === 'dark' ? '#0C0D10' : '#F5F5F3');
    localStorage.setItem('halo_portal_mode', m);
  };
  if (saved === 'dark' || saved === 'light') applyMode(saved);

  document.querySelectorAll('[data-toggle-mode]').forEach((btn) => {
    btn.addEventListener('click', () => applyMode(currentMode() === 'dark' ? 'light' : 'dark'));
  });

  // Drawer toggle
  const drawer = document.getElementById('make-drawer');
  document.querySelectorAll('[data-toggle-drawer]').forEach((btn) => {
    btn.addEventListener('click', () => {
      if (!drawer) return;
      const open = drawer.classList.toggle('hidden');
      btn.textContent = open ? '+ Make keys' : 'Close';
    });
  });

  // Quick day chips
  const daysInput = document.querySelector('input[name="days"]');
  document.querySelectorAll('[data-day-chip]').forEach((btn) => {
    btn.addEventListener('click', () => {
      if (!daysInput) return;
      daysInput.value = btn.getAttribute('data-day-chip') || '';
      daysInput.focus();
    });
  });

  // 1-click Copy & Copy message
  const flash = (btn, text) => {
    const prev = btn.textContent;
    btn.textContent = text;
    setTimeout(() => { btn.textContent = prev; }, 1400);
  };
  document.querySelectorAll('[data-copy]').forEach((btn) => {
    btn.addEventListener('click', () => {
      navigator.clipboard?.writeText(btn.getAttribute('data-copy') || '');
      flash(btn, 'Copied');
    });
  });
  document.querySelectorAll('[data-copy-msg]').forEach((btn) => {
    btn.addEventListener('click', () => {
      const code = btn.getAttribute('data-copy-msg') || '';
      navigator.clipboard?.writeText('Halo Pro Key: ' + code + '\\nActivate in Halo Island -> Settings -> Pro (1 PC seat).');
      flash(btn, 'Message copied');
    });
  });

  // Keys search + state filter + sort
  const list = document.getElementById('keys-list');
  const search = document.getElementById('key-search');
  const clearBtn = document.getElementById('key-clear');
  const sortSel = document.getElementById('key-sort');
  const emptyFiltered = document.getElementById('keys-empty-filter');
  let activeState = 'all';

  const applyKeysFilter = () => {
    if (!list) return;
    const q = (search?.value || '').trim().toLowerCase();
    if (clearBtn) clearBtn.classList.toggle('hidden', !q);
    const cards = Array.from(list.querySelectorAll('.row-card'));
    const mode = sortSel?.value || 'newest';
    cards.sort((a, b) => {
      if (mode === 'expiring') {
        const ae = Number(a.dataset.exp || Number.MAX_SAFE_INTEGER);
        const be = Number(b.dataset.exp || Number.MAX_SAFE_INTEGER);
        return ae - be;
      }
      if (mode === 'redeemed') return Number(b.dataset.red || 0) - Number(a.dataset.red || 0);
      return Number(b.dataset.created || 0) - Number(a.dataset.created || 0);
    });
    let shown = 0;
    for (const c of cards) {
      const okState = activeState === 'all' || c.dataset.state === activeState;
      const okQ = !q || (c.dataset.search || '').includes(q);
      c.classList.toggle('hidden', !(okState && okQ));
      if (okState && okQ) shown++;
      list.appendChild(c);
    }
    if (emptyFiltered) emptyFiltered.classList.toggle('hidden', shown > 0);
  };

  document.querySelectorAll('[data-filt]').forEach((btn) => {
    btn.addEventListener('click', () => {
      activeState = btn.getAttribute('data-filt') || 'all';
      document.querySelectorAll('[data-filt]').forEach((b) => b.classList.toggle('on', b === btn));
      applyKeysFilter();
    });
  });
  search?.addEventListener('input', applyKeysFilter);
  sortSel?.addEventListener('change', applyKeysFilter);
  clearBtn?.addEventListener('click', () => { if (search) { search.value = ''; applyKeysFilter(); search.focus(); } });

  // Audit search
  const aList = document.getElementById('audit-list');
  const aSearch = document.getElementById('audit-search');
  const aClear = document.getElementById('audit-clear');
  const aEmpty = document.getElementById('audit-empty-filter');
  const applyAuditFilter = () => {
    if (!aList) return;
    const q = (aSearch?.value || '').trim().toLowerCase();
    if (aClear) aClear.classList.toggle('hidden', !q);
    let shown = 0;
    for (const c of aList.querySelectorAll('.audit-card')) {
      const ok = !q || (c.dataset.search || '').includes(q);
      c.classList.toggle('hidden', !ok);
      if (ok) shown++;
    }
    if (aEmpty) aEmpty.classList.toggle('hidden', shown > 0);
  };
  aSearch?.addEventListener('input', applyAuditFilter);
  aClear?.addEventListener('click', () => { if (aSearch) { aSearch.value = ''; applyAuditFilter(); aSearch.focus(); } });

  // '/' shortcut focuses search
  window.addEventListener('keydown', (e) => {
    if (e.key === '/' && !['INPUT', 'TEXTAREA', 'SELECT'].includes(document.activeElement?.tagName)) {
      const target = search || aSearch;
      if (target) { e.preventDefault(); target.focus(); }
    }
  });
})();`;

// Halo the mascot, as the app icon draws him (draw_mascot in tools/make_brand.py).
const MARK = '<svg class="mark" aria-hidden="true" focusable="false" viewBox="0 0 100 100"><rect class="tile" x="4.7" y="4.7" width="90.6" height="90.6" rx="20.27"/><rect x="33.01" y="34.9" width="15.1" height="30.2" rx="7.55"/><rect x="51.89" y="34.9" width="15.1" height="30.2" rx="7.55"/></svg>';
const WARN_ICON = '<svg viewBox="0 0 24 24" aria-hidden="true"><path fill="currentColor" d="M12 2 1 21h22L12 2Zm-1 7h2v6h-2V9Zm0 8h2v2h-2v-2Z"/></svg>';
const THEME_ICON = '<svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true"><circle cx="12" cy="12" r="4"/><path d="M12 2v2m0 16v2M4.93 4.93l1.41 1.41m11.32 11.32 1.41 1.41M2 12h2m16 0h2M4.93 19.07l1.41-1.41m11.32-11.32 1.41-1.41"/></svg>';
const SEARCH_ICON = '<svg class="search-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true"><circle cx="11" cy="11" r="7"/><path d="m20 20-3.5-3.5"/></svg>';

function page(title, inner) {
  return `<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1,viewport-fit=cover"><meta name="theme-color" content="#0C0D10"><meta name="apple-mobile-web-app-capable" content="yes"><title>${esc(title)} · Halo Pro keys</title><link rel="manifest" href="/manifest.json"><link rel="icon" href="/icon.svg" type="image/svg+xml"><link rel="stylesheet" href="/admin.css?v=${ASSET_V}"><script defer src="/admin.js?v=${ASSET_V}"></script></head><body>${inner}</body></html>`;
}

const csvCell = (v) => `"${String(v ?? '').replace(/"/g, '""')}"`;

/**
 * The server. `opts`: { dataDir, privateKey, adminToken, secureCookie, now }.
 * Returns { admin, redeem } request handlers (tested without listening).
 */
export function pushCfSync(licenses, cfSyncUrl, cfAdminSecret, onResult) {
  if (!cfSyncUrl || !cfAdminSecret || !licenses.length) return;
  const payload = licenses.map((l) => ({
    id: l.id,
    code_hash: l.code_sha256,
    kind: l.kind,
    days: l.days,
    created_at: l.created_at,
    revoked_at: l.revoked_at,
    redeemed_at: l.redeemed_at,
    expires_at: l.expires_at,
    seat: l.seat ?? 0,
    device_sha256: l.device_sha256 ?? null,
  }));
  fetch(cfSyncUrl, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json', Authorization: `Bearer ${cfAdminSecret}` },
    body: JSON.stringify({ licenses: payload }),
    signal: AbortSignal.timeout(8000),
  })
    .then((r) => {
      if (!r.ok) {
        console.warn(`[cf-sync] HTTP ${r.status}`);
        onResult?.(false, `HTTP ${r.status}`);
      } else {
        onResult?.(true, 'OK');
      }
    })
    .catch((err) => {
      console.warn(`[cf-sync] ${err?.message ?? err}`);
      onResult?.(false, err?.message ?? 'Error');
    });
}

export function createLicenseServer(opts) {
  const { dataDir, privateKey, adminToken } = opts;
  if (!adminToken || adminToken.length < 32) throw new Error('LICENSE_ADMIN_TOKEN must be set, 32 characters or more');
  const now = opts.now ?? (() => Date.now());
  const cfSyncUrl = opts.cfSyncUrl ?? process.env.CF_SYNC_URL ?? '';
  const cfAdminSecret = opts.cfAdminSecret ?? process.env.CF_ADMIN_SECRET ?? '';
  const cfSync = { configured: Boolean(cfSyncUrl && cfAdminSecret), state: 'idle', detail: '' };
  const trackCfSync = (ok, detail) => {
    cfSync.state = ok ? 'ok' : 'error';
    cfSync.detail = detail;
  };
  const store = new Store(dataDir);
  const publicKey = crypto.createPublicKey(privateKey);
  const kid = keyId(publicKey);
  const sealKey = codeKey(privateKey);
  const tokenHash = crypto.createHash('sha256').update(adminToken).digest();
  const sessions = new Map(); // id -> { csrf, until }
  const loginFails = new Limiter(LIMITS.loginFailures, LIMITS.loginWindowMs);
  const redeemByAddr = new Limiter(LIMITS.redeemPerMinute, 60_000);
  const redeemAll = new Limiter(LIMITS.redeemGlobalPerMinute, 60_000);
  // The portal's two Outfit weights, read once (about 33 KB).
  const fontDir = path.join(path.dirname(fileURLToPath(import.meta.url)), 'public');
  const fonts = new Map(FONTS.map((f) => [`/fonts/${f}`, fs.readFileSync(path.join(fontDir, f))]));
  const cookieFlags = `HttpOnly; SameSite=Strict; Path=/${opts.secureCookie ? '; Secure' : ''}`;

  const session = (req) => {
    const id = cookies(req).hl_admin;
    const s = id && sessions.get(id);
    if (!s || s.until < now()) {
      if (id) sessions.delete(id);
      return null;
    }
    return { id, ...s };
  };

  const formFields = (text) => Object.fromEntries(new URLSearchParams(text));

  async function admin(req, res) {
    const peer = req.socket.remoteAddress;
    if (!isTailnetOrLoopback(peer)) return send(res, 403, 'Forbidden', { 'Content-Type': 'text/plain' });
    const url = new URL(req.url, 'http://admin');
    try {
      if (req.method === 'GET' && url.pathname === '/admin.css') return send(res, 200, CSS, { 'Content-Type': 'text/css; charset=utf-8', 'Cache-Control': CACHE_LONG });
      if (req.method === 'GET' && url.pathname === '/admin.js') return send(res, 200, ADMIN_JS, { 'Content-Type': 'application/javascript; charset=utf-8', 'Cache-Control': CACHE_LONG });
      if (req.method === 'GET' && url.pathname === '/manifest.json') return send(res, 200, MANIFEST, { 'Content-Type': 'application/manifest+json; charset=utf-8', 'Cache-Control': CACHE_LONG });
      if (req.method === 'GET' && url.pathname === '/icon.svg') return send(res, 200, ICON_SVG, { 'Content-Type': 'image/svg+xml; charset=utf-8', 'Cache-Control': CACHE_LONG });
      if (req.method === 'GET' && fonts.has(url.pathname)) return send(res, 200, fonts.get(url.pathname), { 'Content-Type': 'font/woff2', 'Cache-Control': CACHE_LONG });
      if (url.pathname === '/login') {
        if (req.method === 'GET') return send(res, 200, page('Sign in', loginForm()), { 'Content-Type': 'text/html; charset=utf-8' });
        if (req.method !== 'POST') return send(res, 405, 'Method not allowed', { 'Content-Type': 'text/plain' });
        if (loginFails.count(peer, now()) >= LIMITS.loginFailures) {
          store.audit({ action: 'login_blocked', peer });
          return send(res, 429, page('Sign in', loginForm('Too many tries. Wait 15 minutes.')), { 'Content-Type': 'text/html; charset=utf-8' });
        }
        const f = formFields(await readBody(req));
        const given = crypto.createHash('sha256').update(String(f.token ?? '')).digest();
        if (!crypto.timingSafeEqual(given, tokenHash)) {
          loginFails.take(peer, now());
          store.audit({ action: 'login_failed', peer });
          return send(res, 401, page('Sign in', loginForm('That token is not right.')), { 'Content-Type': 'text/html; charset=utf-8' });
        }
        loginFails.clear(peer);
        const id = crypto.randomBytes(32).toString('base64url');
        sessions.set(id, { csrf: crypto.randomBytes(32).toString('base64url'), until: now() + LIMITS.sessionMs, peer });
        store.audit({ action: 'login', peer });
        return send(res, 303, '', { Location: '/', 'Set-Cookie': `hl_admin=${id}; ${cookieFlags}; Max-Age=${LIMITS.sessionMs / 1000}` });
      }
      const s = session(req);
      if (!s) return send(res, 303, '', { Location: '/login' });
      const actor = `admin@${s.peer}`;
      if (req.method === 'POST') {
        const f = formFields(await readBody(req));
        const a = Buffer.from(String(f.csrf ?? ''));
        const b = Buffer.from(s.csrf);
        if (a.length !== b.length || !crypto.timingSafeEqual(a, b)) return send(res, 403, 'Forbidden', { 'Content-Type': 'text/plain' });
        if (url.pathname === '/keys') {
          let codes, error;
          try {
            codes = makeKeys(store, { kind: f.kind, days: f.days, count: f.count, note: f.note, actor, sealKey }, now());
            pushCfSync(codes.map((c) => store.byId(c.id)).filter(Boolean), cfSyncUrl, cfAdminSecret, trackCfSync);
          } catch (e) {
            if (!(e instanceof UserError)) throw e;
            error = e.message;
          }
          return send(res, error ? 400 : 200, page('Keys', home(s, store, codes, error)), { 'Content-Type': 'text/html; charset=utf-8' });
        }
        if (url.pathname === '/view') {
          // A key shown again, to an admin only; the audit names the license, never the code.
          const l = store.byId(String(f.id ?? ''));
          const code = l?.code_sealed ? openCode(sealKey, l.code_sealed) : null;
          if (!code) return send(res, 404, page('Keys', home(s, store, null, l ? 'This key was made before keys were kept, or with another signing key.' : 'No such license.')), { 'Content-Type': 'text/html; charset=utf-8' });
          store.audit({ action: 'view_key', actor, id: l.id });
          return send(res, 200, page('Keys', home(s, store, [{ id: l.id, code }], null, true)), { 'Content-Type': 'text/html; charset=utf-8' });
        }
        if (url.pathname === '/note') {
          try {
            updateNote(store, String(f.id ?? ''), f.note, actor);
          } catch (e) {
            if (!(e instanceof UserError)) throw e;
            return send(res, 404, page('Keys', home(s, store, null, e.message)), { 'Content-Type': 'text/html; charset=utf-8' });
          }
          return send(res, 303, '', { Location: '/' });
        }
        if (url.pathname === '/sync') {
          pushCfSync(store.data.licenses, cfSyncUrl, cfAdminSecret, trackCfSync);
          return send(res, 303, '', { Location: '/' });
        }
        if (url.pathname === '/revoke') {
          const revId = String(f.id ?? '');
          try {
            revoke(store, revId, actor, now());
            const l = store.byId(revId);
            if (l) pushCfSync([l], cfSyncUrl, cfAdminSecret, trackCfSync);
          } catch (e) {
            if (!(e instanceof UserError)) throw e;
            return send(res, 404, page('Keys', home(s, store, null, e.message)), { 'Content-Type': 'text/html; charset=utf-8' });
          }
          return send(res, 303, '', { Location: '/' });
        }
        if (url.pathname === '/logout') {
          sessions.delete(s.id);
          store.audit({ action: 'logout', peer: s.peer });
          return send(res, 303, '', { Location: '/login', 'Set-Cookie': `hl_admin=; ${cookieFlags}; Max-Age=0` });
        }
        return send(res, 404, 'Not found', { 'Content-Type': 'text/plain' });
      }
      if (req.method === 'GET' && url.pathname === '/') return send(res, 200, page('Keys', home(s, store)), { 'Content-Type': 'text/html; charset=utf-8' });
      if (req.method === 'GET' && url.pathname === '/audit') return send(res, 200, page('Audit', auditPage(s, store)), { 'Content-Type': 'text/html; charset=utf-8' });
      if (req.method === 'GET' && url.pathname === '/export.csv') {
        const t = now();
        const header = 'id,kind,days,state,created_at,redeemed_at,expires_at,seat,note';
        const lines = [...store.data.licenses]
          .sort((a, b) => b.created_at - a.created_at)
          .map((l) => [l.id, l.kind, l.days ?? '', stateOf(l, t), homeTimes(l.created_at), homeTimes(l.redeemed_at), homeTimes(l.expires_at), l.device_sha256 ? `${l.device_sha256.slice(0, 12)} #${l.seat ?? 0}` : '', l.note].map(csvCell).join(','));
        return send(res, 200, [header, ...lines].join('\n') + '\n', { 'Content-Type': 'text/csv; charset=utf-8', 'Content-Disposition': 'attachment; filename="halo-licenses.csv"' });
      }
      return send(res, 404, 'Not found', { 'Content-Type': 'text/plain' });
    } catch (e) {
      if (e instanceof UserError) return send(res, 400, 'Bad request', { 'Content-Type': 'text/plain' });
      console.error('admin: error', e?.code ?? e?.name ?? 'unknown');
      return send(res, 500, 'Server error', { 'Content-Type': 'text/plain' });
    }
  }

  function homeTimes(t) {
    return t ? new Date(t).toISOString().slice(0, 16).replace('T', ' ') : '';
  }

  const csrfField = (s) => `<input type="hidden" name="csrf" value="${esc(s.csrf)}">`;

  function bar(s, current) {
    const tab = (href, name) => `<a href="${href}"${current === name ? ' aria-current="page"' : ''}>${name}</a>`;
    return `<header class="topbar"><div class="topbar-in"><a class="brand" href="/">${MARK}<span>Halo Pro keys</span></a>
<nav class="seg-nav" aria-label="Pages">${tab('/', 'Keys')}${tab('/audit', 'Audit')}</nav>
<div class="top-right"><button type="button" class="icon-btn" data-toggle-mode title="Toggle light / dark">${THEME_ICON}</button><form method="post" action="/logout">${csrfField(s)}<button class="text-btn">Sign out</button></form></div></div></header>`;
  }

  function pwaBar(s, current) {
    const tab = (href, name) => `<a href="${href}"${current === name ? ' aria-current="page"' : ''}>${name}</a>`;
    return `<nav class="pwa-bar" aria-label="Mobile navigation">${tab('/', 'Keys')}${tab('/audit', 'Audit')}<form method="post" action="/logout">${csrfField(s)}<button>Sign out</button></form></nav>`;
  }

  function home(s, st, codes, error, viewed = false) {
    const t = now();
    const STATES = ['active', 'unused', 'expired', 'lapsed', 'revoked'];
    const counts = Object.fromEntries(STATES.map((k) => [k, 0]));
    for (const l of st.data.licenses) counts[stateOf(l, t)]++;
    const rows = [...st.data.licenses]
      .sort((a, b) => b.created_at - a.created_at)
      .slice(0, 500)
      .map((l) => {
        const state = stateOf(l, t);
        const hidden = `${csrfField(s)}<input type="hidden" name="id" value="${esc(l.id)}">`;
        const view = l.code_sealed ? `<form method="post" action="/view">${hidden}<button class="btn-ghost">View key</button></form>` : '';
        const editNote = `<details><summary class="btn-ghost">Note</summary><form method="post" action="/note" class="note-pop">${hidden}<input class="inp" name="note" value="${esc(l.note)}" maxlength="${LIMITS.noteMax}" placeholder="Note / remark"><button class="btn-ghost">Save</button></form></details>`;
        const revokeBtn = state === 'revoked' ? '' : `<details class="rev"><summary class="btn-ghost">Revoke…</summary><form method="post" action="/revoke">${hidden}<button class="btn-danger">Revoke for good</button><span class="muted">Can't be undone.</span></form></details>`;
        const seat = l.device_sha256 ? `Seat <code>${esc(l.device_sha256.slice(0, 12))}</code> #${l.seat ?? 0}` : 'Unbound';
        const dates = `Made ${homeTimes(l.created_at)}${l.redeemed_at ? ` · Redeemed ${homeTimes(l.redeemed_at)}` : ''}${l.expires_at ? ` · Ends ${homeTimes(l.expires_at)}` : ''}`;
        const searchBlob = `${l.id} ${l.note} ${l.device_sha256 ?? ''} ${l.kind} ${state}`.toLowerCase();
        return `<article class="row-card" data-state="${state}" data-created="${l.created_at}" data-red="${l.redeemed_at ?? 0}" data-exp="${l.expires_at ?? ''}" data-search="${esc(searchBlob)}">
<div class="tier-tag ${l.kind === 'pro' ? 'pro' : ''}">${l.kind === 'pro' ? 'PRO' : 'TRL'}</div>
<div class="cell-id"><code>${esc(l.id.slice(0, 8))}</code><div class="cell-sub">${l.days ? `${l.days} days` : 'Lifetime'}</div></div>
<div class="cell-badge"><span class="badge s-${state}">${state}</span></div>
<div class="cell-note-wrap" style="min-width:0"><div class="cell-note" title="${esc(l.note)}">${l.note ? esc(l.note) : '<span class="muted">No note</span>'}</div><div class="cell-sub">${dates}</div></div>
<div class="cell-seat">${seat}</div>
<div class="acts">${view}${editNote}${revokeBtn}</div>
</article>`;
      })
      .join('');
    const made = codes?.length
      ? `<section class="secret-box" role="alert"><div class="secret-head"><h2>${WARN_ICON}${viewed ? 'This key is a secret.' : 'New keys.'}</h2><span class="muted" style="font-size:12.5px">${viewed ? 'Viewing it is in the audit log.' : 'View key shows them again later.'}</span></div>
<div class="secret-list">${codes.map((c) => `<div class="secret-item"><div><code>${esc(c.code)}</code><div class="cell-sub mono">${esc(c.id.slice(0, 8))}</div></div><div class="copy-acts"><button type="button" class="btn-ghost" data-copy="${esc(c.code)}">Copy</button><button type="button" class="btn-ghost" data-copy-msg="${esc(c.code)}">Copy message</button></div></div>`).join('')}</div>${
          codes.length > 1 ? `<label class="fld" style="margin-top:12px">All ${codes.length} codes, one per line<textarea readonly rows="${Math.min(codes.length, 10)}">${codes.map((c) => esc(c.code)).join('\n')}</textarea></label>` : ''
        }</section>`
      : '';
    const cfBadge = cfSync.configured
      ? `<span class="dot-tag ${cfSync.state === 'error' ? 'warn' : cfSync.state === 'idle' ? 'idle' : ''}"><i></i>CF Sync: ${cfSync.state === 'error' ? esc(cfSync.detail) : cfSync.state === 'ok' ? 'OK' : 'Ready'}</span>`
      : '';
    const cfRetry = cfSync.configured && cfSync.state === 'error'
      ? `<form method="post" action="/sync">${csrfField(s)}<button class="text-btn">Retry sync</button></form>`
      : '';
    const listHtml = rows
      ? `<div class="list" id="keys-list">${rows}</div><div class="empty hidden" id="keys-empty-filter">No matching keys.</div>`
      : '<p class="empty">No keys yet. Make the first one above.</p>';
    return `${bar(s, 'Keys')}<main class="shell">
<div class="head-row"><div><h1>Keys</h1><div class="sub"><span class="dot-tag"><i></i>Internal · Tailnet only</span>${cfBadge}</div></div>
<div class="head-acts">${cfRetry}<a class="text-btn" href="/export.csv">Export CSV</a><button type="button" class="btn-primary" data-toggle-drawer>${error ? 'Close' : '+ Make keys'}</button></div></div>
${made}
<section class="drawer${error ? '' : ' hidden'}" id="make-drawer">${error ? `<p class="error" role="alert">${esc(error)}</p>` : ''}<form method="post" action="/keys">${csrfField(s)}
<div class="drawer-grid">
<label class="fld">Kind<select class="inp" name="kind"><option value="pro">Halo Pro</option><option value="trial">Trial Pro</option></select></label>
<label class="fld">Days<input class="inp" name="days" type="number" min="1" max="${LIMITS.maxDays}" placeholder="No end"></label>
<label class="fld">How many<input class="inp" name="count" type="number" min="1" max="${LIMITS.keysPerBatch}" value="1"></label>
<label class="fld span2">Note / Remark<input class="inp" name="note" maxlength="${LIMITS.noteMax}" placeholder="Customer, order #, or batch"></label>
<button class="btn-primary span2">Make keys</button>
</div>
<div class="day-chips"><span class="muted" style="font-size:12px">Quick days:</span><button type="button" class="chip" data-day-chip="7">7d</button><button type="button" class="chip" data-day-chip="14">14d</button><button type="button" class="chip" data-day-chip="30">30d</button><button type="button" class="chip" data-day-chip="365">365d</button><button type="button" class="chip" data-day-chip="">Lifetime</button></div>
<p class="policy">Days count from redemption; leave empty for no end. Each key is one seat: one PC at a time. Activating it on another PC moves the seat there and the first PC drops to Free at its next daily check. Unredeemed keys lapse after ${LIMITS.redeemWindowDays} days.</p>
</form></section>
<div class="controls">
<div class="search-bar"><div class="search-wrap">${SEARCH_ICON}<input class="search-inp" id="key-search" type="search" placeholder="Search ID, note, remark, seat… (/)"><button type="button" class="search-clr hidden" id="key-clear" aria-label="Clear">×</button></div>
<select class="sort-sel" id="key-sort" aria-label="Sort keys"><option value="newest">Newest</option><option value="expiring">Expiring soon</option><option value="redeemed">Recently redeemed</option></select></div>
<div class="pills"><button type="button" class="pill on" data-filt="all">All <b>${st.data.licenses.length}</b></button>${STATES.map((k) => `<button type="button" class="pill" data-filt="${k}">${k[0].toUpperCase() + k.slice(1)} <b>${counts[k]}</b></button>`).join('')}</div>
</div>
${listHtml}</main>${pwaBar(s, 'Keys')}`;
  }

  function auditPage(s, st) {
    const rows = st
      .auditTail()
      .map((e) => {
        const act = String(e.action).replace(/[^a-z_]/g, '');
        const who = String(e.actor ?? e.peer ?? '');
        const lic = String(e.id ?? (e.ids ?? []).join(', ')).slice(0, 200);
        const kind = String(e.kind ?? '');
        const blob = `${e.at} ${act} ${who} ${lic} ${kind}`.toLowerCase();
        return `<article class="audit-card" data-search="${esc(blob)}"><div><span class="badge a-${esc(act)}">${esc(e.action)}</span></div><div style="min-width:0"><code>${esc(who)}</code>${kind ? `<span class="cell-sub" style="margin-left:8px">${esc(kind)}</span>` : ''}</div><div class="audit-lic">${lic ? `<code>${esc(lic)}</code>` : '<span class="muted">—</span>'}</div><div class="cell-sub mono" style="text-align:right">${esc(e.at)}</div></article>`;
      })
      .join('');
    const listHtml = rows
      ? `<div class="list" id="audit-list">${rows}</div><div class="empty hidden" id="audit-empty-filter">No matching audit entries.</div>`
      : '<p class="empty">No entries yet.</p>';
    return `${bar(s, 'Audit')}<main class="shell"><div class="head-row"><div><h1>Audit</h1><p class="sub">The newest 200 entries, newest first. Never a code, a token or a secret.</p></div></div>
<div class="controls"><div class="search-bar"><div class="search-wrap">${SEARCH_ICON}<input class="search-inp" id="audit-search" type="search" placeholder="Filter action, actor, license… (/)"><button type="button" class="search-clr hidden" id="audit-clear" aria-label="Clear">×</button></div></div></div>
${listHtml}</main>${pwaBar(s, 'Audit')}`;
  }

  function loginForm(error) {
    return `<main class="login-wrap"><button type="button" class="icon-btn login-theme" data-toggle-mode title="Toggle light / dark">${THEME_ICON}</button><div class="login-card">${MARK}<h1>Halo Pro keys</h1><p class="sub">Internal. Reachable on the tailnet only.</p>${error ? `<p class="error" role="alert" style="margin-top:16px">${esc(error)}</p>` : ''}<form method="post" action="/login"><label class="fld">Admin token<input class="inp" type="password" name="token" autocomplete="current-password" autofocus></label><button class="btn-primary">Sign in</button></form></div></main>`;
  }

  async function redeemApi(req, res) {
    const peer = opts.trustProxy ? String(req.headers['x-forwarded-for'] ?? '').split(',')[0].trim() || req.socket.remoteAddress : req.socket.remoteAddress;
    const url = new URL(req.url, 'http://api');
    try {
      if (req.method !== 'POST' || !['/api/redeem', '/api/status'].includes(url.pathname)) return send(res, 404, { error: 'not_found' });
      if (!String(req.headers['content-type'] ?? '').startsWith('application/json')) return send(res, 415, { error: 'json_only' });
      if (!redeemAll.take('all', now()) || !redeemByAddr.take(peer, now())) return send(res, 429, { error: 'busy' }, { 'Retry-After': '60' });
      let body;
      try {
        body = JSON.parse(await readBody(req));
      } catch {
        return send(res, 400, { error: 'malformed' });
      }
      if (typeof body !== 'object' || body === null) return send(res, 400, { error: 'malformed' });
      const r = url.pathname === '/api/redeem' ? redeem(store, privateKey, kid, body, now()) : status(store, body, now());
      return send(res, r.status, r.body);
    } catch (e) {
      if (e instanceof UserError) return send(res, 413, { error: 'too_large' });
      console.error('redeem: error', e?.code ?? e?.name ?? 'unknown');
      return send(res, 500, { error: 'server' });
    }
  }

  return { admin, redeem: redeemApi, store, kid };
}

// ---------- the command line ----------

function arg(argv, name, fallback) {
  const i = argv.indexOf(name);
  return i >= 0 ? argv[i + 1] : fallback;
}

function readPrivateKey(file) {
  const st = fs.statSync(file);
  if (process.platform !== 'win32' && (st.mode & 0o077) !== 0) throw new Error(`${file} must be readable by its owner only (chmod 600)`);
  const key = crypto.createPrivateKey(fs.readFileSync(file));
  if (key.asymmetricKeyDetails?.namedCurve !== 'prime256v1') throw new Error('the signing key must be P-256');
  return key;
}

async function main(argv) {
  const cmd = argv[0];
  if (cmd === 'init-key') {
    const file = arg(argv, '--key');
    if (!file) throw new Error('init-key --key <path outside the repository>');
    if (fs.existsSync(file)) throw new Error(`${file} exists; refusing to overwrite a signing key`);
    const { privateKey, publicKey } = crypto.generateKeyPairSync('ec', { namedCurve: 'P-256' });
    fs.writeFileSync(file, privateKey.export({ format: 'pem', type: 'pkcs8' }), { mode: 0o600 });
    // The public half only: this line goes into crates/halo-core/data/license-keys.txt.
    console.log(`${keyId(publicKey)} ${publicPoint(publicKey).toString('hex')}`);
    return;
  }
  if (cmd !== 'serve') throw new Error('usage: license-server.mjs init-key --key <file> | serve --key <file> --data <dir> --admin-host <tailscale ip> [--admin-port 8790] [--redeem-host <ip> --redeem-port 8791 --trust-proxy] [--secure-cookie]');
  const adminHost = arg(argv, '--admin-host', '127.0.0.1');
  if (!isTailnetOrLoopback(adminHost)) throw new Error(`--admin-host ${adminHost} is not a Tailscale or loopback address; the portal is never public`);
  const srv = createLicenseServer({
    dataDir: arg(argv, '--data', path.join(path.dirname(fileURLToPath(import.meta.url)), 'license-data')),
    privateKey: readPrivateKey(arg(argv, '--key')),
    adminToken: process.env.LICENSE_ADMIN_TOKEN,
    secureCookie: argv.includes('--secure-cookie'),
    trustProxy: argv.includes('--trust-proxy'),
  });
  const adminPort = Number(arg(argv, '--admin-port', 8790));
  const a = http.createServer(srv.admin).listen(adminPort, adminHost, () => console.log(`license admin on ${adminHost}:${a.address().port} (key ${srv.kid})`));
  const redeemHost = arg(argv, '--redeem-host');
  if (redeemHost) {
    const r = http.createServer(srv.redeem).listen(Number(arg(argv, '--redeem-port', 8791)), redeemHost, () => console.log(`license redeem API on ${redeemHost}:${r.address().port}`));
  }
}

if (process.argv[1] && fileURLToPath(import.meta.url) === path.resolve(process.argv[1])) {
  main(process.argv.slice(2)).catch((e) => {
    console.error(String(e.message ?? e));
    process.exit(1);
  });
}
