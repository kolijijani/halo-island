// Cloudflare Worker for Halo Island license redemption, active-device heartbeat,
// offline auto-kick, and multi-device conflict detection.

const CODE_RE = /^HALO-[A-Z0-9]{5}-[A-Z0-9]{5}-[A-Z0-9]{5}-[A-Z0-9]{5}$/;
const DEVICE_RE = /^[0-9a-f]{64}$/;
const LIC_RE = /^[a-zA-Z0-9_-]{4,64}$/;
const ALIVE_WINDOW_MS = 10 * 60 * 1000; // 10 minutes
const MAX_KNOWN_DEVICES = 16;

const SECURITY_HEADERS = {
  'Content-Type': 'application/json; charset=utf-8',
  'Cache-Control': 'no-store',
  'X-Content-Type-Options': 'nosniff',
};

function json(status, body) {
  return new Response(JSON.stringify(body), { status, headers: SECURITY_HEADERS });
}

function normalizeCode(code) {
  return String(code ?? '').replace(/\s+/g, '').toUpperCase();
}

function sanitizeDeviceName(name) {
  const s = String(name ?? '').trim().replace(/[\r\n\t]+/g, ' ').slice(0, 64);
  return s || null;
}

async function sha256Hex(str) {
  const buf = await crypto.subtle.digest('SHA-256', new TextEncoder().encode(str));
  return [...new Uint8Array(buf)].map((b) => b.toString(16).padStart(2, '0')).join('');
}

function b64u(bytes) {
  let bin = '';
  for (let i = 0; i < bytes.length; i++) bin += String.fromCharCode(bytes[i]);
  return btoa(bin).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
}

let cachedKey = null;
async function getSigningKey(env) {
  if (cachedKey) return cachedKey;
  const jwk = JSON.parse(env.SIGNING_KEY_JWK);
  cachedKey = await crypto.subtle.importKey(
    'jwk',
    jwk,
    { name: 'ECDSA', namedCurve: 'P-256' },
    false,
    ['sign'],
  );
  return cachedKey;
}

async function signToken(env, grant) {
  const key = await getSigningKey(env);
  const payload = b64u(new TextEncoder().encode(JSON.stringify(grant)));
  const msg = 'HL1.' + payload;
  const sig = new Uint8Array(
    await crypto.subtle.sign(
      { name: 'ECDSA', hash: 'SHA-256' },
      key,
      new TextEncoder().encode(msg),
    ),
  );
  return msg + '.' + b64u(sig);
}

function stateOf(l, now) {
  if (l.revoked_at != null) return 'revoked';
  if (l.expires_at != null && now >= l.expires_at) return 'expired';
  if (l.redeemed_at != null) return 'active';
  return 'unused';
}

function parseKnown(raw) {
  try {
    const arr = JSON.parse(raw || '[]');
    return Array.isArray(arr) ? arr.filter((x) => typeof x === 'string') : [];
  } catch {
    return [];
  }
}

function addKnown(list, device) {
  const next = list.filter((d) => d !== device);
  next.push(device);
  if (next.length > MAX_KNOWN_DEVICES) next.splice(0, next.length - MAX_KNOWN_DEVICES);
  return next;
}

function isOtherDeviceAlive(l, now) {
  return l.last_seen_at != null && now - l.last_seen_at < ALIVE_WINDOW_MS;
}

async function makeGrantAndSign(env, l, device, seat, now) {
  const note = typeof l.note === 'string' && l.note.trim() ? l.note.trim() : undefined;
  const grant = {
    v: 1,
    kid: env.SIGNING_KID || 'cf-2026-01',
    lic: l.id,
    kind: l.kind,
    iat: Math.floor(now / 1000),
    exp: l.expires_at != null ? Math.floor(l.expires_at / 1000) : null,
    dev: device,
    seat,
    ...(note ? { note } : {}),
  };
  const token = await signToken(env, grant);
  return { token, exp: grant.exp };
}

async function handleRedeem(env, body, now) {
  const code = normalizeCode(body?.code);
  const device = String(body?.device ?? '');
  const deviceName = sanitizeDeviceName(body?.device_name);
  const force = Boolean(body?.force);

  if (!CODE_RE.test(code) || !DEVICE_RE.test(device)) {
    return json(400, { error: 'malformed' });
  }

  const hash = await sha256Hex('halo-license/1 code\n' + code);
  const l = await env.DB.prepare('SELECT * FROM licenses WHERE code_hash = ?').bind(hash).first();
  if (!l) return json(404, { error: 'unknown_code' });

  const st = stateOf(l, now);
  if (st === 'revoked') return json(403, { error: 'revoked' });
  if (st === 'expired') return json(410, { error: 'expired' });

  const known = addKnown(parseKnown(l.known_devices), device);

  if (l.redeemed_at == null) {
    const expiresAt = l.days == null ? null : now + l.days * 86_400_000;
    const seat = 1;
    await env.DB.prepare(
      'UPDATE licenses SET redeemed_at = ?, expires_at = ?, device_sha256 = ?, device_name = ?, seat = ?, last_seen_at = ?, known_devices = ? WHERE id = ?',
    )
      .bind(now, expiresAt, device, deviceName, seat, now, JSON.stringify(known), l.id)
      .run();
    const updated = { ...l, expires_at: expiresAt };
    const { token, exp } = await makeGrantAndSign(env, updated, device, seat, now);
    return json(200, { token, kind: l.kind, exp, seat });
  }

  if (l.device_sha256 === device) {
    await env.DB.prepare(
      'UPDATE licenses SET device_name = COALESCE(?, device_name), last_seen_at = ?, known_devices = ? WHERE id = ?',
    )
      .bind(deviceName, now, JSON.stringify(known), l.id)
      .run();
    const seat = l.seat || 1;
    const { token, exp } = await makeGrantAndSign(env, l, device, seat, now);
    return json(200, { token, kind: l.kind, exp, seat });
  }

  // Different device: check whether the current seat holder is alive.
  const otherAlive = isOtherDeviceAlive(l, now);
  if (otherAlive && !force) {
    // Remember this device as authorized (it presented the valid code), but wait for confirmation.
    await env.DB.prepare('UPDATE licenses SET known_devices = ? WHERE id = ?')
      .bind(JSON.stringify(known), l.id)
      .run();
    return json(409, {
      error: 'device_conflict',
      lic: l.id,
      active_device: l.device_name || 'another PC',
      last_seen_at: l.last_seen_at,
    });
  }

  // Offline auto-kick or explicit user force take-over.
  const seat = (l.seat || 0) + 1;
  await env.DB.prepare(
    'UPDATE licenses SET device_sha256 = ?, device_name = ?, seat = ?, last_seen_at = ?, known_devices = ? WHERE id = ?',
  )
    .bind(device, deviceName, seat, now, JSON.stringify(known), l.id)
    .run();
  const { token, exp } = await makeGrantAndSign(env, l, device, seat, now);
  return json(200, { token, kind: l.kind, exp, seat, kicked_offline: !otherAlive });
}

async function handleStatus(env, body, now) {
  const lic = String(body?.lic ?? '');
  const device = String(body?.device ?? '');
  const seat = body?.seat;
  const deviceName = sanitizeDeviceName(body?.device_name);

  if (!LIC_RE.test(lic) || !DEVICE_RE.test(device)) {
    return json(400, { error: 'malformed' });
  }
  if (seat !== undefined && !(Number.isInteger(seat) && seat >= 0)) {
    return json(400, { error: 'malformed' });
  }

  const l = await env.DB.prepare('SELECT * FROM licenses WHERE id = ?').bind(lic).first();
  if (!l) return json(200, { state: 'revoked' });

  const st = stateOf(l, now);
  if (st !== 'active') return json(200, { state: st });

  // Current active seat holder: update heartbeat.
  if (l.device_sha256 === device && (seat === undefined || seat === (l.seat || 0))) {
    await env.DB.prepare(
      'UPDATE licenses SET last_seen_at = ?, device_name = COALESCE(?, device_name) WHERE id = ?',
    )
      .bind(now, deviceName, l.id)
      .run();
    const serverNote = typeof l.note === 'string' ? l.note.trim() : '';
    if (body?.note !== undefined && String(body.note).trim() !== serverNote) {
      const { token } = await makeGrantAndSign(env, l, device, l.seat || 1, now);
      return json(200, { state: 'active', token });
    }
    return json(200, { state: 'active' });
  }

  // Seat moved to another device: only allow auto-reclaim / conflict prompt for known devices.
  const known = parseKnown(l.known_devices);
  if (!known.includes(device)) {
    return json(200, { state: 'revoked' });
  }

  if (!isOtherDeviceAlive(l, now)) {
    // Other device is offline -> auto-kick it and seamlessly re-issue token for this device!
    const nextSeat = (l.seat || 0) + 1;
    await env.DB.prepare(
      'UPDATE licenses SET device_sha256 = ?, device_name = COALESCE(?, device_name), seat = ?, last_seen_at = ? WHERE id = ?',
    )
      .bind(device, deviceName, nextSeat, now, l.id)
      .run();
    const { token, exp } = await makeGrantAndSign(env, l, device, nextSeat, now);
    return json(200, {
      state: 'active',
      token,
      kind: l.kind,
      exp,
      seat: nextSeat,
      kicked_offline: true,
    });
  }

  // Both devices are alive simultaneously -> ask the user via conflict popup!
  return json(200, {
    state: 'conflict',
    active_device: l.device_name || 'another PC',
    last_seen_at: l.last_seen_at,
  });
}

async function handleTakeover(env, body, now) {
  const lic = String(body?.lic ?? '');
  const device = String(body?.device ?? '');
  const deviceName = sanitizeDeviceName(body?.device_name);

  if (!LIC_RE.test(lic) || !DEVICE_RE.test(device)) {
    return json(400, { error: 'malformed' });
  }

  const l = await env.DB.prepare('SELECT * FROM licenses WHERE id = ?').bind(lic).first();
  if (!l) return json(404, { error: 'unknown_license' });

  const st = stateOf(l, now);
  if (st === 'revoked') return json(403, { error: 'revoked' });
  if (st === 'expired') return json(410, { error: 'expired' });

  const known = parseKnown(l.known_devices);
  if (!known.includes(device) && l.device_sha256 !== device) {
    return json(403, { error: 'unauthorized_device' });
  }

  const nextSeat = (l.seat || 0) + 1;
  await env.DB.prepare(
    'UPDATE licenses SET device_sha256 = ?, device_name = ?, seat = ?, last_seen_at = ? WHERE id = ?',
  )
    .bind(device, deviceName, nextSeat, now, l.id)
    .run();
  const { token, exp } = await makeGrantAndSign(env, l, device, nextSeat, now);
  return json(200, { token, kind: l.kind, exp, seat: nextSeat });
}

async function handleAdminSync(env, req, body) {
  const auth = req.headers.get('Authorization') || '';
  if (!env.ADMIN_SECRET || auth !== `Bearer ${env.ADMIN_SECRET}`) {
    return json(401, { error: 'unauthorized' });
  }

  const items = Array.isArray(body?.licenses) ? body.licenses : [];
  if (items.length === 0) return json(400, { error: 'empty' });

  const stmts = [];
  for (const item of items) {
    if (!item?.id || !item?.code_hash || !item?.kind) continue;
    const known = item.device_sha256 ? JSON.stringify([item.device_sha256]) : '[]';
    stmts.push(
      env.DB.prepare(
        `INSERT INTO licenses (id, code_hash, kind, days, created_at, revoked_at, redeemed_at, expires_at, seat, device_sha256, known_devices, note)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT(id) DO UPDATE SET
           revoked_at = COALESCE(excluded.revoked_at, licenses.revoked_at),
           kind = excluded.kind,
           days = excluded.days,
           note = COALESCE(excluded.note, licenses.note)`,
      ).bind(
        String(item.id),
        String(item.code_hash),
        String(item.kind),
        item.days ?? null,
        Number(item.created_at ?? Date.now()),
        item.revoked_at ?? null,
        item.redeemed_at ?? null,
        item.expires_at ?? null,
        Number(item.seat ?? 0),
        item.device_sha256 ?? null,
        known,
        item.note ?? null,
      ),
    );
  }

  if (stmts.length > 0) await env.DB.batch(stmts);
  return json(200, { ok: true, synced: stmts.length });
}

export default {
  async fetch(req, env) {
    const url = new URL(req.url);
    if (req.method === 'GET' && url.pathname === '/health') {
      return json(200, { ok: true, service: 'halo-license' });
    }
    if (req.method !== 'POST') {
      return json(404, { error: 'not_found' });
    }

    let body;
    try {
      const text = await req.text();
      if (text.length > 262_144) return json(413, { error: 'too_large' });
      body = text ? JSON.parse(text) : {};
    } catch {
      return json(400, { error: 'bad_json' });
    }

    const now = Date.now();
    switch (url.pathname) {
      case '/api/redeem':
        return handleRedeem(env, body, now);
      case '/api/status':
        return handleStatus(env, body, now);
      case '/api/takeover':
        return handleTakeover(env, body, now);
      case '/admin/sync':
        return handleAdminSync(env, req, body);
      default:
        return json(404, { error: 'not_found' });
    }
  },
};
