// Zero-dependency deployer for Halo Island Cloudflare Worker + D1.
// Reads credentials from C:\work\secrets\cf-halo.env (or environment variables).
// Never prints secrets to stdout.

import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const SECRETS_DIR = 'C:\\work\\secrets';
const ENV_FILE = process.env.CF_ENV_FILE || path.join(SECRETS_DIR, 'cf-agv.env');
const SIGNING_FILE = path.join(SECRETS_DIR, 'cf-halo-signing.json');

const WORKER_NAME = 'halo-license';
const DB_NAME = 'halo-licenses';
const SIGNING_KID = 'cf-2026-01';

function loadEnvFile(filePath) {
  const out = {};
  if (!fs.existsSync(filePath)) return out;
  for (const raw of fs.readFileSync(filePath, 'utf8').replace(/^\uFEFF/, '').split(/\r?\n/)) {
    const line = raw.trim();
    if (!line || line.startsWith('#')) continue;
    const eq = line.indexOf('=');
    if (eq <= 0) continue;
    const k = line.slice(0, eq).trim();
    let v = line.slice(eq + 1).trim();
    if ((v.startsWith('"') && v.endsWith('"')) || (v.startsWith("'") && v.endsWith("'"))) {
      v = v.slice(1, -1);
    }
    out[k] = v;
  }
  return out;
}

const fileEnv = loadEnvFile(ENV_FILE);
const ACCOUNT_ID =
  process.env.CLOUDFLARE_ACCOUNT_ID ||
  process.env.CF_ACCOUNT_ID ||
  fileEnv.CLOUDFLARE_ACCOUNT_ID ||
  fileEnv.CF_ACCOUNT_ID ||
  '7b97e127a9c49f19fb8c357deee8f4ca';

const API_TOKEN =
  process.env.CLOUDFLARE_API_TOKEN ||
  process.env.CF_API_TOKEN ||
  fileEnv.CLOUDFLARE_API_TOKEN ||
  fileEnv.CF_API_TOKEN;

if (!API_TOKEN) {
  console.error('Missing Cloudflare API token in environment or C:\\work\\secrets\\cf-halo.env');
  process.exit(1);
}

const CF_BASE = `https://api.cloudflare.com/client/v4/accounts/${ACCOUNT_ID}`;

async function cf(endpoint, options = {}) {
  const headers = {
    Authorization: 'Bearer ' + API_TOKEN,
    ...(options.headers || {}),
  };
  const res = await fetch(`${CF_BASE}${endpoint}`, { ...options, headers });
  const data = await res.json();
  if (!res.ok || data.success === false) {
    throw new Error(`CF API ${endpoint} failed (${res.status}): ${JSON.stringify(data.errors || data)}`);
  }
  return data.result;
}

function loadOrCreateSigningMaterial() {
  if (fs.existsSync(SIGNING_FILE)) {
    return JSON.parse(fs.readFileSync(SIGNING_FILE, 'utf8'));
  }
  const { publicKey, privateKey } = crypto.generateKeyPairSync('ec', { namedCurve: 'prime256v1' });
  const jwk = privateKey.export({ format: 'jwk' });
  const x = Buffer.from(jwk.x, 'base64url');
  const y = Buffer.from(jwk.y, 'base64url');
  const uncompressedHex = Buffer.concat([Buffer.from([0x04]), x, y]).toString('hex');
  const adminSecret = crypto.randomBytes(32).toString('hex');

  const material = {
    kid: SIGNING_KID,
    public_key_hex: uncompressedHex,
    private_jwk: jwk,
    admin_secret: adminSecret,
    created_at: new Date().toISOString(),
  };
  fs.mkdirSync(SECRETS_DIR, { recursive: true });
  fs.writeFileSync(SIGNING_FILE, JSON.stringify(material, null, 2), { mode: 0o600 });
  return material;
}

async function ensureDatabase() {
  const dbs = await cf('/d1/database');
  const existing = dbs.find((d) => d.name === DB_NAME);
  if (existing) return existing.uuid;
  const created = await cf('/d1/database', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ name: DB_NAME }),
  });
  return created.uuid;
}

async function applySchema(dbId) {
  const sql = fs.readFileSync(path.join(__dirname, 'schema.sql'), 'utf8');
  await cf(`/d1/database/${dbId}/query`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ sql }),
  });
  try {
    await cf(`/d1/database/${dbId}/query`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ sql: 'ALTER TABLE licenses ADD COLUMN note TEXT;' }),
    });
  } catch (e) {
    if (!String(e.message || e).includes('duplicate column')) throw e;
  }
}

async function deployWorker(dbId, material) {
  const workerCode = fs.readFileSync(path.join(__dirname, 'worker.js'), 'utf8');
  const metadata = {
    main_module: 'worker.js',
    compatibility_date: '2026-01-01',
    bindings: [
      { type: 'd1', name: 'DB', id: dbId },
      { type: 'plain_text', name: 'SIGNING_KID', text: material.kid },
      { type: 'secret_text', name: 'SIGNING_KEY_JWK', text: JSON.stringify(material.private_jwk) },
      { type: 'secret_text', name: 'ADMIN_SECRET', text: material.admin_secret },
    ],
  };

  const form = new FormData();
  form.append('metadata', new Blob([JSON.stringify(metadata)], { type: 'application/json' }));
  form.append('worker.js', new Blob([workerCode], { type: 'application/javascript+module' }), 'worker.js');

  await cf(`/workers/scripts/${WORKER_NAME}`, {
    method: 'PUT',
    body: form,
  });

  // Enable workers.dev subdomain for this worker
  await cf(`/workers/scripts/${WORKER_NAME}/subdomain`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ enabled: true }),
  });

  const sub = await cf('/workers/subdomain');
  return `https://${WORKER_NAME}.${sub.subdomain}.workers.dev`;
}

async function main() {
  const material = loadOrCreateSigningMaterial();
  const dbId = await ensureDatabase();
  await applySchema(dbId);
  const workerUrl = await deployWorker(dbId, material);

  // Verify /health
  const healthRes = await fetch(`${workerUrl}/health`);
  const healthJson = await healthRes.json();

  console.log('DEPLOY_OK');
  console.log(`WORKER_URL=${workerUrl}`);
  console.log(`D1_UUID=${dbId}`);
  console.log(`PUBLIC_KEY_LINE=${material.kid} ${material.public_key_hex}`);
  console.log(`HEALTH=${JSON.stringify(healthJson)}`);
}

main().catch((err) => {
  console.error(err.message);
  process.exit(1);
});
