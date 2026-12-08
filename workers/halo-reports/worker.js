const COOKIE_NAME = "halo_rep_sess";
const MAX_BODY_BYTES = 32 * 1024;
const SESSION_TTL_SEC = 24 * 3600;
const LOGIN_WINDOW_MS = 15 * 60 * 1000;
const LOGIN_MAX_ATTEMPTS = 5;
const loginAttempts = new Map();

function checkLoginLimit(ip) {
  const now = Date.now();
  const rec = loginAttempts.get(ip);
  if (!rec || now > rec.resetAt) return { ok: true, remaining: LOGIN_MAX_ATTEMPTS };
  return { ok: rec.count < LOGIN_MAX_ATTEMPTS, retryAfter: Math.ceil((rec.resetAt - now) / 1000) };
}

function recordLoginFail(ip) {
  const now = Date.now();
  const rec = loginAttempts.get(ip);
  if (!rec || now > rec.resetAt) loginAttempts.set(ip, { count: 1, resetAt: now + LOGIN_WINDOW_MS });
  else rec.count += 1;
}

function json(data, status = 200, headers = {}) {
  return new Response(JSON.stringify(data), {
    status,
    headers: { "Content-Type": "application/json; charset=utf-8", "Cache-Control": "no-store", ...headers },
  });
}

function html(body, status = 200, headers = {}) {
  return new Response(body, {
    status,
    headers: { "Content-Type": "text/html; charset=utf-8", "Cache-Control": "no-store", ...headers },
  });
}

function clip(v, max) {
  if (typeof v !== "string") return "";
  return v.slice(0, max);
}

async function sha256Hex(str) {
  const buf = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(str));
  return [...new Uint8Array(buf)].map((b) => b.toString(16).padStart(2, "0")).join("");
}

async function hmacHex(secret, msg) {
  const key = await crypto.subtle.importKey(
    "raw",
    new TextEncoder().encode(secret),
    { name: "HMAC", hash: "SHA-256" },
    false,
    ["sign"]
  );
  const sig = await crypto.subtle.sign("HMAC", key, new TextEncoder().encode(msg));
  return [...new Uint8Array(sig)].map((b) => b.toString(16).padStart(2, "0")).join("");
}

function safeEq(a, b) {
  if (typeof a !== "string" || typeof b !== "string" || a.length !== b.length) return false;
  let diff = 0;
  for (let i = 0; i < a.length; i++) diff |= a.charCodeAt(i) ^ b.charCodeAt(i);
  return diff === 0;
}

function getCookie(req, name) {
  const raw = req.headers.get("Cookie") || "";
  for (const part of raw.split(";")) {
    const idx = part.indexOf("=");
    if (idx < 0) continue;
    if (part.slice(0, idx).trim() === name) return decodeURIComponent(part.slice(idx + 1).trim());
  }
  return null;
}

async function makeSessionToken(env) {
  const exp = Math.floor(Date.now() / 1000) + SESSION_TTL_SEC;
  const sig = await hmacHex(env.SESSION_SECRET, `admin:${exp}`);
  return `${exp}.${sig}`;
}

async function isAuthed(req, env) {
  const tok = getCookie(req, COOKIE_NAME);
  if (!tok || !env.SESSION_SECRET) return false;
  const parts = tok.split(".");
  if (parts.length !== 2) return false;
  const exp = Number(parts[0]);
  if (!Number.isFinite(exp) || exp < Math.floor(Date.now() / 1000)) return false;
  const expected = await hmacHex(env.SESSION_SECRET, `admin:${exp}`);
  return safeEq(parts[1], expected);
}

const FONTS_LINK = `<link rel="preconnect" href="https://fonts.googleapis.com"><link rel="preconnect" href="https://fonts.gstatic.com" crossorigin><link rel="stylesheet" href="https://fonts.googleapis.com/css2?family=Inter:wght@400;500;600&family=JetBrains+Mono:wght@400;500&family=Outfit:wght@500;600;700&display=swap">`;

const LOGIN_HTML = `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<meta name="theme-color" content="#000000">
<title>Halo Island — Portal</title>
${FONTS_LINK}
<style>
  :root{
    --bg:#000000;--surface:#141118;--surface2:#1d1823;--ink:#fdf5f8;--muted:#a89ba4;
    --line:rgba(255,214,230,.12);--ember:#f48fb1;--ember-hi:#f9b8d0;--accent-ink:#1a0912;
    --danger:#fb7185;--display:"Outfit",system-ui,sans-serif;--ui:"Inter",system-ui,sans-serif;
  }
  *{box-sizing:border-box}
  html,body{height:100%;margin:0}
  body{
    background:var(--bg);color:var(--ink);font-family:var(--ui);
    display:grid;place-items:center;padding:24px;overflow:hidden;position:relative;
  }
  .wrap{position:relative;width:min(400px,100%);display:flex;flex-direction:column;align-items:center;gap:22px}
  .island{
    display:inline-flex;align-items:center;gap:10px;
    padding:9px 18px 9px 12px;border-radius:999px;
    background:linear-gradient(180deg,#18141e,#100d14);
    border:1px solid rgba(255,214,230,.16);
    box-shadow:0 12px 34px rgba(0,0,0,.55), inset 0 1px 0 rgba(255,232,240,.14);
  }
  .dot{
    width:10px;height:10px;border-radius:50%;
    background:radial-gradient(circle at 35% 35%,#ffe8f0,#f48fb1 55%,#ec4899);
    box-shadow:0 0 14px rgba(244,143,177,.75);
  }
  .island span{font-family:var(--display);font-weight:600;font-size:14px;letter-spacing:-.01em;color:var(--ink)}
  .island small{font-size:12px;color:var(--muted);padding-left:8px;border-left:1px solid var(--line)}
  .panel{
    width:100%;padding:32px 30px 28px;border-radius:24px;
    background:linear-gradient(180deg,rgba(26,21,32,.86),rgba(17,14,22,.92));
    border:1px solid var(--line);
    box-shadow:0 28px 70px rgba(0,0,0,.62), inset 0 1px 0 rgba(255,232,240,.08);
    backdrop-filter:blur(18px);
  }
  h1{margin:0 0 6px;font-family:var(--display);font-size:24px;font-weight:600;letter-spacing:-.02em}
  .lead{margin:0 0 24px;color:var(--muted);font-size:14px;line-height:1.5}
  label{display:block;font-size:13px;font-weight:500;color:#d6c8d1;margin-bottom:8px}
  .field{position:relative}
  input{
    width:100%;padding:12px 44px 12px 14px;border-radius:12px;
    border:1px solid rgba(255,214,230,.14);background:#0d0b11;color:var(--ink);
    font-family:var(--ui);font-size:14px;outline:none;transition:border-color .16s,box-shadow .16s;
  }
  input:focus{border-color:var(--ember);box-shadow:0 0 0 3px rgba(244,143,177,.16)}
  .eye{
    position:absolute;right:8px;top:50%;transform:translateY(-50%);
    background:transparent;border:0;color:var(--muted);padding:6px;border-radius:8px;cursor:pointer;
    display:grid;place-items:center;
  }
  .eye:hover{color:var(--ink);background:rgba(255,255,255,.06)}
  .submit{
    margin-top:16px;width:100%;padding:12px 16px;border:0;border-radius:12px;
    background:linear-gradient(180deg,var(--ember-hi),var(--ember));color:var(--accent-ink);
    font-family:var(--display);font-size:15px;font-weight:600;cursor:pointer;
    transition:transform .12s,filter .15s;
  }
  .submit:hover{filter:brightness(1.06)}
  .submit:active{transform:translateY(1px)}
  .submit:disabled{opacity:.6;cursor:wait}
  .err{margin-top:12px;color:var(--danger);font-size:13px;min-height:18px}
</style>
</head>
<body>
<div class="wrap">
  <div class="island"><span class="dot"></span><span>Halo Island</span><small>Portal</small></div>
  <form class="panel" id="f">
    <h1>Sign in</h1>
    <p class="lead">Review crash reports, bugs, feature requests, and user feedback from Halo Island.</p>
    <label for="pw">Admin password</label>
    <div class="field">
      <input id="pw" type="password" placeholder="Enter password" autocomplete="current-password" required autofocus>
      <button type="button" class="eye" id="togglePw" aria-label="Show password">
        <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M2 12s3.5-7 10-7 10 7 10 7-3.5 7-10 7-10-7-10-7Z"/><circle cx="12" cy="12" r="3"/></svg>
      </button>
    </div>
    <button class="submit" id="btn" type="submit">Sign in</button>
    <div class="err" id="err" role="alert"></div>
  </form>
</div>
<script>
const pw = document.getElementById('pw');
document.getElementById('togglePw').onclick = () => {
  pw.type = pw.type === 'password' ? 'text' : 'password';
  pw.focus();
};
document.getElementById('f').onsubmit = async (e) => {
  e.preventDefault();
  const err = document.getElementById('err');
  const btn = document.getElementById('btn');
  err.textContent = '';
  btn.disabled = true;
  btn.textContent = 'Signing in...';
  try {
    const r = await fetch('/login', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ password: pw.value })
    });
    if (r.ok) { location.reload(); return; }
    err.textContent = r.status === 429 ? 'Too many failed attempts. Try again later.' : 'Password did not match. Try again.';
  } catch {
    err.textContent = 'Could not reach server. Check your connection.';
  }
  btn.disabled = false;
  btn.textContent = 'Sign in';
};
</script>
</body></html>`;

const DASH_HTML = `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<meta name="theme-color" content="#0b0a0e">
<title>Halo Island — Portal</title>
${FONTS_LINK}
<style>
  :root{
    --bg:#0b0a0e;--surface:#131018;--surface2:#1b1622;--surface3:#231d2c;
    --ink:#fdf5f8;--ink2:#d8cbd4;--muted:#9b8d97;--line:rgba(255,214,230,.10);--line2:rgba(255,214,230,.18);
    --ember:#f48fb1;--ember-hi:#f9b8d0;--accent-ink:#1a0912;
    --crash:#fb7185;--crash-bg:rgba(251,113,133,.14);
    --bug:#7dd3fc;--bug-bg:rgba(125,211,252,.13);
    --feature:#c084fc;--feature-bg:rgba(192,132,252,.15);
    --feedback:#34d399;--feedback-bg:rgba(52,211,153,.14);
    --anomaly:#fb923c;--anomaly-bg:rgba(251,146,60,.15);
    --open:#fbbf24;--open-bg:rgba(251,191,36,.14);
    --fixed:#4ade80;--fixed-bg:rgba(74,222,128,.14);
    --ignored:#9b8d97;--ignored-bg:rgba(155,141,151,.15);
    --display:"Outfit",system-ui,sans-serif;--ui:"Inter",system-ui,sans-serif;
    --mono:"JetBrains Mono",ui-monospace,SFMono-Regular,Consolas,monospace;
  }
  *{box-sizing:border-box}
  html,body{height:100%;margin:0}
  body{
    background:var(--bg);color:var(--ink);font-family:var(--ui);
    display:flex;flex-direction:column;overflow:hidden;
  }
  ::-webkit-scrollbar{width:8px;height:8px}
  ::-webkit-scrollbar-track{background:transparent}
  ::-webkit-scrollbar-thumb{background:rgba(255,214,230,.14);border-radius:999px}
  ::-webkit-scrollbar-thumb:hover{background:rgba(255,214,230,.24)}

  /* Top header */
  header{
    display:flex;align-items:center;gap:14px;padding:12px 20px;flex-wrap:wrap;
    background:linear-gradient(180deg,#15111b,#110e16);
    border-bottom:1px solid var(--line);position:relative;z-index:2;
  }
  .brand{
    display:inline-flex;align-items:center;gap:9px;
    padding:6px 14px 6px 10px;border-radius:999px;
    background:#0c0a10;border:1px solid rgba(255,214,230,.15);
    box-shadow:inset 0 1px 0 rgba(255,232,240,.1);
  }
  .brand .dot{
    width:9px;height:9px;border-radius:50%;
    background:radial-gradient(circle at 35% 35%,#ffe8f0,#f48fb1 55%,#ec4899);
    box-shadow:0 0 12px rgba(244,143,177,.7);
  }
  .brand strong{font-family:var(--display);font-size:14px;font-weight:600;letter-spacing:-.01em}
  .brand span{font-size:12px;color:var(--muted);padding-left:8px;border-left:1px solid var(--line)}

  .seg{
    display:inline-flex;background:#0d0b11;padding:3px;border-radius:11px;
    border:1px solid var(--line);gap:2px;
  }
  .seg button{
    border:0;background:transparent;color:var(--muted);padding:6px 12px;border-radius:8px;
    font-family:var(--ui);font-size:13px;font-weight:500;cursor:pointer;
    display:inline-flex;align-items:center;gap:6px;transition:background .15s,color .15s;
  }
  .seg button:hover{color:var(--ink)}
  .seg button.on{background:var(--surface2);color:var(--ink);box-shadow:inset 0 1px 0 rgba(255,232,240,.08)}
  .seg .cnt{
    font-size:11px;padding:1px 6px;border-radius:999px;background:rgba(255,214,230,.08);color:var(--ink2);
  }
  .seg button.on .cnt{background:rgba(244,143,177,.2);color:var(--ember-hi)}

  .search-wrap{position:relative;flex:1;min-width:180px;max-width:300px}
  .search-wrap svg{position:absolute;left:11px;top:50%;transform:translateY(-50%);color:var(--muted);pointer-events:none}
  .search{
    width:100%;padding:8px 12px 8px 34px;border-radius:10px;
    border:1px solid var(--line);background:#0d0b11;color:var(--ink);
    font-family:var(--ui);font-size:13px;outline:none;transition:border-color .15s;
  }
  .search:focus{border-color:var(--ember)}
  .search::placeholder{color:var(--muted)}

  .spacer{flex:1}
  .hdr-actions{display:flex;align-items:center;gap:8px}

  .btn{
    display:inline-flex;align-items:center;gap:6px;
    background:var(--surface2);color:var(--ink);border:1px solid var(--line);
    border-radius:10px;padding:7px 12px;font-family:var(--ui);font-size:13px;font-weight:500;
    cursor:pointer;transition:background .14s,border-color .14s,transform .1s;
  }
  .btn:hover{background:var(--surface3);border-color:var(--line2)}
  .btn:active{transform:translateY(1px)}
  .btn.primary{
    background:linear-gradient(180deg,var(--ember-hi),var(--ember));
    color:var(--accent-ink);border-color:transparent;font-weight:600;
  }
  .btn.primary:hover{filter:brightness(1.06)}
  .btn.ghost{background:transparent;border-color:transparent;color:var(--muted)}
  .btn.ghost:hover{background:var(--surface2);color:var(--ink)}
  .btn.danger{background:rgba(251,113,133,.12);color:#fda4af;border-color:rgba(251,113,133,.25)}
  .btn.danger:hover{background:rgba(251,113,133,.22);border-color:rgba(251,113,133,.45)}
  .btn.spin svg{animation:rot .6s linear infinite}
  @keyframes rot{to{transform:rotate(360deg)}}

  /* Workspace */
  main{flex:1;display:grid;grid-template-columns:370px 1fr;min-height:0}
  @media(max-width:900px){main{grid-template-columns:1fr;grid-template-rows:38vh 1fr}}

  /* Report list */
  .sidebar{
    border-right:1px solid var(--line);background:var(--surface);
    display:flex;flex-direction:column;min-height:0;
  }
  .side-bar-top{
    padding:10px 14px;border-bottom:1px solid var(--line);
    display:flex;align-items:center;justify-content:space-between;gap:8px;font-size:12px;color:var(--muted);flex-wrap:wrap;
  }
  .side-filters{
    padding:8px 12px;border-bottom:1px solid var(--line);display:flex;gap:6px;align-items:center;background:#100d15;
  }
  .side-filters select{
    flex:1;min-width:0;padding:5px 8px;border-radius:8px;border:1px solid var(--line);
    background:#0d0b11;color:var(--ink2);font-family:var(--ui);font-size:12px;outline:none;
  }
  .side-filters select:focus{border-color:var(--ember)}
  .bulk-bar{
    display:none;align-items:center;gap:6px;padding:8px 12px;border-bottom:1px solid var(--line);
    background:rgba(244,143,177,.1);font-size:12px;flex-wrap:wrap;
  }
  .bulk-bar.show{display:flex}
  .bulk-bar .b-cnt{font-weight:600;color:var(--ember-hi);margin-right:auto}
  .bulk-bar button{
    padding:4px 8px;border-radius:7px;border:1px solid var(--line2);background:var(--surface2);
    color:var(--ink);font-size:11.5px;cursor:pointer;
  }
  .bulk-bar button:hover{background:var(--surface3)}
  .bulk-bar button.danger{color:#fda4af;border-color:rgba(251,113,133,.35)}
  .summary-strip{
    display:flex;align-items:center;gap:14px;padding:7px 20px;border-bottom:1px solid var(--line);
    background:#0f0c14;font-size:12px;color:var(--muted);flex-wrap:wrap;
  }
  .sum-pill{display:inline-flex;align-items:center;gap:6px}
  .sum-pill strong{font-family:var(--mono);font-size:12.5px;color:var(--ink)}
  .sum-pill.crash strong{color:var(--crash)}
  .sum-pill.anomaly strong{color:var(--anomaly)}
  .sum-pill.today strong{color:var(--ember-hi)}
  .idle-warn{
    position:fixed;bottom:20px;left:50%;transform:translateX(-50%);
    display:none;align-items:center;gap:12px;padding:10px 16px;border-radius:12px;
    background:#261a2e;border:1px solid rgba(251,191,36,.45);color:#fef3c7;
    font-size:13px;box-shadow:0 16px 40px rgba(0,0,0,.6);z-index:30;
  }
  .idle-warn.show{display:flex}
  .i-chk{
    accent-color:var(--ember);cursor:pointer;margin:0 4px 0 0;width:14px;height:14px;flex-shrink:0;
  }
  .btn.on{background:rgba(244,143,177,.18);border-color:rgba(244,143,177,.4);color:var(--ember-hi)}
  .kind-pills{display:inline-flex;gap:3px;flex-wrap:wrap}
  .kind-pills button{
    border:1px solid transparent;background:transparent;color:var(--muted);
    padding:3px 7px;border-radius:7px;font-size:11.5px;font-weight:500;cursor:pointer;
  }
  .kind-pills button:hover{color:var(--ink)}
  .kind-pills button.on{background:var(--surface2);color:var(--ink);border-color:var(--line)}

  .list{flex:1;overflow:auto;padding:10px;display:flex;flex-direction:column;gap:6px}
  .item{
    position:relative;padding:12px 13px 12px 16px;border-radius:14px;
    background:rgba(255,255,255,.015);border:1px solid transparent;
    cursor:pointer;text-align:left;transition:background .14s,border-color .14s;
  }
  .item::before{
    content:"";position:absolute;left:5px;top:12px;bottom:12px;width:3px;border-radius:99px;
    background:var(--bug);opacity:.55;
  }
  .item.is-crash::before{background:var(--crash);opacity:.85}
  .item.is-anomaly::before{background:var(--anomaly);opacity:.85}
  .item.is-feature::before{background:var(--feature);opacity:.75}
  .item.is-feedback::before{background:var(--feedback);opacity:.75}
  .item:hover{background:var(--surface2);border-color:var(--line)}
  .item.active{
    background:linear-gradient(180deg,rgba(244,143,177,.11),rgba(27,22,34,.95));
    border-color:rgba(244,143,177,.35);
  }
  .i-top{display:flex;align-items:center;gap:6px;margin-bottom:5px}
  .tag{
    padding:2px 8px;border-radius:6px;font-size:11px;font-weight:600;letter-spacing:.01em;
    display:inline-flex;align-items:center;gap:4px;
  }
  .t-crash{background:var(--crash-bg);color:var(--crash)}
  .t-anomaly{background:var(--anomaly-bg);color:var(--anomaly)}
  .t-bug{background:var(--bug-bg);color:var(--bug)}
  .t-feature{background:var(--feature-bg);color:var(--feature)}
  .t-feedback{background:var(--feedback-bg);color:var(--feedback)}
  .t-open{background:var(--open-bg);color:var(--open)}
  .t-fixed{background:var(--fixed-bg);color:var(--fixed)}
  .t-ignored{background:var(--ignored-bg);color:var(--ignored)}
  .i-ver{margin-left:auto;font-family:var(--mono);font-size:11px;color:var(--muted)}
  .i-title{
    font-size:13.5px;font-weight:500;color:var(--ink);
    white-space:nowrap;overflow:hidden;text-overflow:ellipsis;
  }
  .i-title.mono{font-family:var(--mono);font-size:12.5px}
  .i-sub{
    margin-top:4px;display:flex;align-items:center;justify-content:space-between;gap:8px;
    font-size:12px;color:var(--muted);
  }
  .i-hw{white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
  .i-time{flex-shrink:0;font-size:11.5px;color:#82747f}

  /* Detail pane */
  .detail{overflow:auto;padding:26px 32px 44px;background:var(--bg);position:relative}
  @media(max-width:900px){.detail{padding:18px 16px 32px}}
  .detail-inner{max-width:960px;margin:0 auto}

  .empty{
    height:100%;display:grid;place-items:center;text-align:center;color:var(--muted);padding:32px;
  }
  .empty-card{max-width:340px}
  .empty-card h3{margin:12px 0 6px;font-family:var(--display);font-size:17px;font-weight:600;color:var(--ink)}
  .empty-card p{margin:0;font-size:13.5px;line-height:1.55;color:var(--muted)}

  .d-head{
    display:flex;align-items:flex-start;justify-content:space-between;gap:16px;flex-wrap:wrap;
    padding-bottom:20px;margin-bottom:22px;border-bottom:1px solid var(--line);
  }
  .d-title-block h2{
    margin:0 0 8px;font-family:var(--display);font-size:22px;font-weight:600;letter-spacing:-.02em;
    display:flex;align-items:center;gap:10px;flex-wrap:wrap;
  }
  .d-meta{font-size:13px;color:var(--muted);display:flex;align-items:center;gap:12px;flex-wrap:wrap}
  .d-actions{display:flex;align-items:center;gap:8px;flex-wrap:wrap}

  .crash-banner{
    display:flex;align-items:center;justify-content:space-between;gap:12px;flex-wrap:wrap;
    padding:14px 16px;border-radius:14px;margin-bottom:22px;
    background:linear-gradient(90deg,rgba(251,113,133,.14),rgba(251,113,133,.04));
    border:1px solid rgba(251,113,133,.28);
  }
  .crash-code{font-family:var(--mono);font-size:14px;font-weight:500;color:#fecdd3}
  .crash-lbl{font-size:12px;color:#fda4af;margin-bottom:3px}

  .sec{margin-bottom:24px}
  .sec-head{display:flex;align-items:center;justify-content:space-between;margin-bottom:10px}
  .sec-head h3{margin:0;font-family:var(--display);font-size:14px;font-weight:600;color:var(--ink2)}

  .specs{
    display:grid;grid-template-columns:repeat(auto-fill,minmax(210px,1fr));
    border:1px solid var(--line);border-radius:16px;overflow:hidden;background:var(--surface);
  }
  .spec{
    padding:12px 15px;border-right:1px solid var(--line);border-bottom:1px solid var(--line);
  }
  .spec .k{font-size:12px;color:var(--muted);margin-bottom:4px}
  .spec .v{font-size:13.5px;color:var(--ink);font-weight:500;word-break:break-word;line-height:1.35}

  .note-box{
    padding:15px 17px;border-radius:14px;background:var(--surface);border:1px solid var(--line);
    white-space:pre-wrap;font-size:14px;line-height:1.6;color:var(--ink);max-width:78ch;
  }
  .note-box.muted{color:var(--muted);font-style:italic}

  .log-shell{
    border-radius:16px;background:#08070b;border:1px solid var(--line);overflow:hidden;
  }
  .log-bar{
    display:flex;align-items:center;justify-content:space-between;padding:8px 14px;
    background:#100d15;border-bottom:1px solid var(--line);font-size:12px;color:var(--muted);
  }
  .log-tools{display:flex;gap:6px}
  .log-tools button{
    background:transparent;border:1px solid var(--line);color:var(--muted);
    padding:3px 9px;border-radius:7px;font-size:11.5px;cursor:pointer;
  }
  .log-tools button:hover,.log-tools button.on{color:var(--ink);border-color:var(--line2);background:var(--surface2)}
  .log-body{
    max-height:48vh;overflow:auto;padding:10px 0;font-family:var(--mono);font-size:12px;line-height:1.55;
  }
  .log-body.wrap .l-txt{white-space:pre-wrap;word-break:break-word}
  .l-row{display:flex;padding:1px 14px;gap:12px}
  .l-row:hover{background:rgba(255,255,255,.03)}
  .l-row.err{background:rgba(251,113,133,.11)}
  .l-row.warn{background:rgba(251,191,36,.07)}
  .l-num{min-width:26px;text-align:right;color:#574b54;user-select:none;flex-shrink:0}
  .l-txt{color:#d2c8d0;white-space:pre}
  .l-row.err .l-txt{color:#fecdd3}
  .l-row.warn .l-txt{color:#fde68a}

  .toast{
    position:fixed;bottom:20px;right:22px;padding:10px 15px;border-radius:12px;
    background:#1f1927;border:1px solid rgba(244,143,177,.35);color:var(--ink);
    font-size:13px;font-weight:500;box-shadow:0 14px 36px rgba(0,0,0,.55);
    opacity:0;transform:translateY(8px);pointer-events:none;transition:opacity .18s,transform .18s;z-index:20;
  }
  .toast.show{opacity:1;transform:translateY(0)}
</style>
</head>
<body>
<header>
  <div class="brand"><span class="dot"></span><strong>Halo Island</strong><span>Portal</span></div>
  <div class="seg" id="statusTabs" role="tablist">
    <button data-st="open" class="on">Open <span class="cnt" id="cOpen">0</span></button>
    <button data-st="fixed">Fixed</button>
    <button data-st="ignored">Ignored</button>
    <button data-st="all">All <span class="cnt" id="cTotal">0</span></button>
  </div>
  <div class="search-wrap">
    <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><circle cx="11" cy="11" r="8"/><path d="m21 21-4.3-4.3"/></svg>
    <input class="search" id="q" type="search" placeholder="Search notes, GPU, crash code, version...">
  </div>
  <div class="spacer"></div>
  <div class="hdr-actions">
    <button class="btn" id="btnAuto" title="Auto-refresh every 60s">Auto: Off</button>
    <button class="btn" id="btnExport" title="Export filtered list as JSON">Export</button>
    <button class="btn" id="btnRefresh" title="Refresh (R)">
      <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M21 12a9 9 0 1 1-2.64-6.36L21 8"/><path d="M21 3v5h-5"/></svg>
      Refresh
    </button>
    <button class="btn ghost" id="btnLogout">Sign out</button>
  </div>
</header>
<div class="summary-strip" id="summaryStrip">
  <span class="sum-pill">Open: <strong id="sOpen">0</strong></span>
  <span class="sum-pill crash">Crashes: <strong id="sCrashes">0</strong></span>
  <span class="sum-pill anomaly">Anomalies: <strong id="sAnom">0</strong></span>
  <span class="sum-pill today">Today: <strong id="sToday">0</strong></span>
</div>

<main>
  <aside class="sidebar">
    <div class="side-bar-top">
      <span id="listCount">0 reports</span>
      <div class="kind-pills" id="kindTabs">
        <button data-kd="all" class="on">All</button>
        <button data-kd="crash">Crash</button>
        <button data-kd="anomaly">Anomaly</button>
        <button data-kd="bug">Bug</button>
        <button data-kd="feature">Feature</button>
        <button data-kd="feedback">Feedback</button>
      </div>
    </div>
    <div class="side-filters">
      <select id="verFilter" title="Filter by app version"><option value="">All versions</option></select>
      <select id="osFilter" title="Filter by OS">
        <option value="">All OS</option>
        <option value="win11">Windows 11</option>
        <option value="win10">Windows 10</option>
        <option value="other">Other OS</option>
      </select>
    </div>
    <div class="bulk-bar" id="bulkBar">
      <span class="b-cnt" id="bulkCnt">0 selected</span>
      <button id="bulkFixed">Fixed</button>
      <button id="bulkIgnore">Ignore</button>
      <button class="danger" id="bulkDel">Delete</button>
      <button id="bulkClear">Clear</button>
    </div>
    <div class="list" id="list"></div>
  </aside>
  <section class="detail" id="detail">
    <div class="empty"><div class="empty-card"><h3>No report selected</h3><p>Pick an entry on the left to inspect PC hardware, user notes, and the halo.log tail.</p></div></div>
  </section>
</main>
<div class="idle-warn" id="idleWarn">
  <span id="idleMsg">Session expires in 60s due to inactivity.</span>
  <button class="btn primary" id="btnStay" style="padding:5px 11px;font-size:12px">Stay signed in</button>
</div>
<div class="toast" id="toast"></div>

<script>
let allReports = [], filtered = [], selectedId = Number(new URLSearchParams(location.search).get('id')) || null;
let curStatus = 'open', curKind = 'all', wrapLog = false, autoRefresh = false, autoTimer = null, lastTopId = 0;
const checkedIds = new Set();
const esc = (s) => String(s || '').replace(/[&<>"]/g, c => ({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;'}[c]));
const parseDate = (t) => { try { return new Date(t.replace(' ', 'T') + 'Z'); } catch { return null; } };
const fmtTime = (t) => { const d = parseDate(t); return d && !isNaN(d) ? d.toLocaleString() : (t || '-'); };
const fmtRel = (t) => {
  const d = parseDate(t); if (!d || isNaN(d)) return '';
  const s = Math.max(0, Math.floor((Date.now() - d.getTime()) / 1000));
  if (s < 60) return s + 's ago';
  if (s < 3600) return Math.floor(s / 60) + 'm ago';
  if (s < 86400) return Math.floor(s / 3600) + 'h ago';
  return Math.floor(s / 86400) + 'd ago';
};
function syncUrl() {
  const target = selectedId ? ('?id=' + selectedId) : location.pathname;
  try { history.replaceState(null, '', target); } catch (_) {}
}
function syncBulkBar() {
  const bar = document.getElementById('bulkBar');
  document.getElementById('bulkCnt').textContent = checkedIds.size + ' selected';
  bar.classList.toggle('show', checkedIds.size > 0);
}
let toastTimer;
function toast(msg) {
  const el = document.getElementById('toast');
  el.textContent = msg;
  el.classList.add('show');
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => el.classList.remove('show'), 2200);
}

function populateVersionFilter() {
  const sel = document.getElementById('verFilter');
  const prev = sel.value;
  const vers = [...new Set(allReports.map(r => r.app_version).filter(Boolean))].sort().reverse();
  sel.innerHTML = '<option value="">All versions</option>' + vers.map(v => '<option value="' + esc(v) + '">v' + esc(v) + '</option>').join('');
  if (vers.includes(prev)) sel.value = prev;
}

async function load(silent = false) {
  const btn = document.getElementById('btnRefresh');
  if (!silent) btn.classList.add('spin');
  try {
    const r = await fetch('/api/reports?status=' + encodeURIComponent(curStatus) + '&kind=' + encodeURIComponent(curKind));
    if (r.status === 401) { location.reload(); return; }
    const data = await r.json();
    const nextReports = data.reports || [];
    const newTop = nextReports[0]?.id || 0;
    if (silent && lastTopId && newTop > lastTopId) toast('New report #' + newTop + ' arrived');
    if (newTop) lastTopId = Math.max(lastTopId, newTop);
    allReports = nextReports;
    const s = data.stats || {};
    document.getElementById('cOpen').textContent = s.open || 0;
    document.getElementById('cTotal').textContent = s.total || 0;
    document.getElementById('sOpen').textContent = s.open || 0;
    document.getElementById('sCrashes').textContent = s.crashes || 0;
    document.getElementById('sAnom').textContent = s.anomalies || 0;
    document.getElementById('sToday').textContent = s.today || 0;
    populateVersionFilter();
    applyFilter();
  } finally {
    if (!silent) setTimeout(() => btn.classList.remove('spin'), 250);
  }
}

function matchOs(os, f) {
  if (!f) return true;
  const s = String(os || '').toLowerCase();
  if (f === 'win11') return s.includes('windows 11') || s.includes('build 22') || s.includes('build 23') || s.includes('build 26');
  if (f === 'win10') return s.includes('windows 10') || s.includes('build 190');
  return !matchOs(os, 'win11') && !matchOs(os, 'win10');
}

function applyFilter() {
  const q = document.getElementById('q').value.trim().toLowerCase();
  const ver = document.getElementById('verFilter').value;
  const osF = document.getElementById('osFilter').value;
  filtered = allReports.filter(r => {
    if (ver && r.app_version !== ver) return false;
    if (osF && !matchOs(r.os_version, osF)) return false;
    if (!q) return true;
    return [r.id, r.app_version, r.os_version, r.cpu, r.gpu, r.crash_code, r.crash_addr, r.note, r.log_tail]
      .some(v => String(v || '').toLowerCase().includes(q));
  });
  document.getElementById('listCount').textContent = filtered.length + (filtered.length === 1 ? ' report' : ' reports');
  if (selectedId && !filtered.some(x => x.id === selectedId)) selectedId = filtered[0]?.id ?? null;
  if (!selectedId && filtered.length) selectedId = filtered[0].id;
  syncUrl();
  renderList();
  renderDetail();
}

const KIND_LABELS = { crash: 'Crash', anomaly: 'Anomaly', bug: 'Bug', feature: 'Feature', feedback: 'Feedback' };
const kindLabel = (k) => KIND_LABELS[k] || 'Feedback';
function renderList() {
  const el = document.getElementById('list');
  if (!filtered.length) {
    el.innerHTML = '<div class="empty"><div class="empty-card"><h3>All clear</h3><p>No reports match this filter.</p></div></div>';
    return;
  }
  el.innerHTML = filtered.map(r => {
    const k = KIND_LABELS[r.kind] ? r.kind : 'bug';
    const defTitle = k === 'anomaly' ? 'Performance anomaly' : k === 'feature' ? 'Feature request' : k === 'feedback' ? 'General feedback' : 'Bug report';
    const title = r.crash_code ? (r.crash_code + (r.crash_addr ? ' @ ' + r.crash_addr : '')) : (r.note || defTitle);
    const sub = r.gpu || r.cpu || r.os_version || ('App v' + (r.app_version || '?'));
    return '<div class="item is-' + esc(k) + (r.id === selectedId ? ' active' : '') + '" data-id="' + r.id + '">' +
      '<div class="i-top">' +
        '<input type="checkbox" class="i-chk" data-chk="' + r.id + '"' + (checkedIds.has(r.id) ? ' checked' : '') + '>' +
        '<span class="tag t-' + esc(k) + '">' + kindLabel(k) + '</span>' +
        '<span class="tag t-' + esc(r.status) + '">' + esc(r.status) + '</span>' +
        '<span class="i-ver">v' + esc(r.app_version || '?') + '</span>' +
      '</div>' +
      '<div class="i-title' + (r.crash_code ? ' mono' : '') + '">#' + r.id + ' ' + esc(title) + '</div>' +
      '<div class="i-sub">' +
        '<span class="i-hw">' + esc(sub) + '</span>' +
        '<span class="i-time" title="' + esc(fmtTime(r.created_at)) + '">' + esc(fmtRel(r.created_at)) + '</span>' +
      '</div>' +
    '</div>';
  }).join('');
  el.querySelectorAll('.i-chk').forEach(chk => {
    chk.onclick = (e) => {
      e.stopPropagation();
      const id = Number(chk.dataset.chk);
      if (chk.checked) checkedIds.add(id); else checkedIds.delete(id);
      syncBulkBar();
    };
  });
  el.querySelectorAll('.item').forEach(node => {
    node.onclick = () => { selectedId = Number(node.dataset.id); syncUrl(); renderList(); renderDetail(); };
  });
}

function renderLog(raw) {
  if (!raw) return '<div class="l-row"><span class="l-num">1</span><span class="l-txt">(empty log)</span></div>';
  return raw.split(/\\r?\\n/).map((line, i) => {
    const lo = line.toLowerCase();
    const cls = (lo.includes('[error]') || lo.includes('native crash') || lo.includes('panic') || lo.includes('device_removed')) ? ' err'
      : (lo.includes('[warn]') || lo.includes('anomaly') || lo.includes('stall')) ? ' warn' : '';
    return '<div class="l-row' + cls + '"><span class="l-num">' + (i + 1) + '</span><span class="l-txt">' + esc(line) + '</span></div>';
  }).join('');
}

function renderDetail() {
  const el = document.getElementById('detail');
  const r = filtered.find(x => x.id === selectedId);
  if (!r) {
    el.innerHTML = '<div class="empty"><div class="empty-card"><h3>No report selected</h3><p>Pick an entry on the left to inspect PC hardware, user notes, and the halo.log tail.</p></div></div>';
    return;
  }
  const nextStatus = r.status === 'fixed' ? 'open' : 'fixed';
  const crashLine = r.crash_code ? (r.crash_code + (r.crash_addr ? ' @ ' + r.crash_addr : '')) : '';
  const k = KIND_LABELS[r.kind] ? r.kind : 'bug';
  const hasSpecs = Boolean(r.os_version || r.cpu || r.gpu || r.ram_gb || r.display);
  const hasLog = Boolean(r.log_tail && r.log_tail.trim());

  el.innerHTML = '<div class="detail-inner">' +
    '<div class="d-head">' +
      '<div class="d-title-block">' +
        '<h2>#' + r.id +
          ' <span class="tag t-' + esc(k) + '">' + kindLabel(k) + '</span>' +
          ' <span class="tag t-' + esc(r.status) + '">' + esc(r.status) + '</span>' +
        '</h2>' +
        '<div class="d-meta"><span>Received ' + esc(fmtTime(r.created_at)) + '</span><span>Version ' + esc(r.app_version || '-') + '</span></div>' +
      '</div>' +
      '<div class="d-actions">' +
        '<button class="btn primary" id="bCopy">Copy for AI</button>' +
        '<button class="btn" id="bCopyMd">Copy Issue MD</button>' +
        '<button class="btn" id="bToggle">' + (nextStatus === 'fixed' ? 'Mark fixed' : 'Reopen') + '</button>' +
        (r.status !== 'ignored' ? '<button class="btn ghost" id="bIgnore">Ignore</button>' : '') +
        '<button class="btn danger" id="bDel">Delete</button>' +
      '</div>' +
    '</div>' +
    (crashLine ? (
      '<div class="crash-banner">' +
        '<div><div class="crash-lbl">Native exception</div><div class="crash-code">' + esc(crashLine) + '</div></div>' +
        '<button class="btn" id="bCopyCrash">Copy address</button>' +
      '</div>'
    ) : '') +
    '<div class="sec">' +
      '<div class="sec-head"><h3>User message</h3></div>' +
      '<div class="note-box' + (r.note ? '' : ' muted') + '">' + esc(r.note || 'No note provided by user.') + '</div>' +
    '</div>' +
    (hasSpecs ? (
      '<div class="sec">' +
        '<div class="sec-head"><h3>System telemetry</h3></div>' +
        '<div class="specs">' +
          spec('Operating system', r.os_version || '-') +
          spec('Processor', r.cpu || '-') +
          spec('Graphics', r.gpu || '-') +
          spec('Memory', r.ram_gb ? r.ram_gb.toFixed(1) + ' GB' : '-') +
          spec('Display', r.display || '-') +
          spec('App build', r.app_version ? 'v' + r.app_version : '-') +
        '</div>' +
      '</div>'
    ) : '') +
    (hasLog ? (
      '<div class="sec">' +
        '<div class="sec-head"><h3>Log output</h3></div>' +
        '<div class="log-shell">' +
          '<div class="log-bar"><span>halo.log tail</span><div class="log-tools">' +
            '<button id="bWrap" class="' + (wrapLog ? 'on' : '') + '">Wrap lines</button>' +
            '<button id="bCopyLog">Copy log</button>' +
          '</div></div>' +
          '<div class="log-body' + (wrapLog ? ' wrap' : '') + '" id="logBody">' + renderLog(r.log_tail) + '</div>' +
        '</div>' +
      '</div>'
    ) : '') +
  '</div>';

  document.getElementById('bCopy').onclick = async () => {
    const md = [
      'Halo Island #' + r.id + ' (' + kindLabel(k) + ', v' + r.app_version + ')',
      hasSpecs ? ('OS: ' + r.os_version + ' | CPU: ' + r.cpu + ' | GPU: ' + r.gpu + ' | RAM: ' + (r.ram_gb ? r.ram_gb.toFixed(1) + ' GB' : '-') + ' | Display: ' + r.display) : '',
      crashLine ? ('Crash: ' + crashLine) : '',
      'Message: ' + (r.note || '(none)'),
      hasLog ? ('Log tail:\\n' + r.log_tail) : ''
    ].filter(Boolean).join('\\n');
    await navigator.clipboard.writeText(md);
    toast('Copied #' + r.id + ' for AI');
  };
  document.getElementById('bCopyMd').onclick = async () => {
    const bt = String.fromCharCode(96), fence = bt + bt + bt;
    const issue = [
      '### [' + kindLabel(k) + '] Portal Report #' + r.id + ' (v' + (r.app_version || '?') + ')',
      '',
      '**Received:** ' + fmtTime(r.created_at),
      crashLine ? ('**Exception:** ' + bt + crashLine + bt) : '',
      '',
      '#### User Message',
      r.note || '_No note provided._',
      hasSpecs ? ('\\n#### System Specs\\n- **OS:** ' + (r.os_version || '-') + '\\n- **CPU:** ' + (r.cpu || '-') + '\\n- **GPU:** ' + (r.gpu || '-') + '\\n- **RAM:** ' + (r.ram_gb ? r.ram_gb.toFixed(1) + ' GB' : '-') + '\\n- **Display:** ' + (r.display || '-')) : '',
      hasLog ? ('\\n#### Log Tail\\n' + fence + 'text\\n' + r.log_tail + '\\n' + fence) : ''
    ].filter(x => x !== '').join('\\n');
    await navigator.clipboard.writeText(issue);
    toast('Copied #' + r.id + ' as GitHub Issue Markdown');
  };
  if (crashLine) {
    document.getElementById('bCopyCrash').onclick = async () => {
      await navigator.clipboard.writeText(crashLine);
      toast('Copied crash address');
    };
  }
  const bCopyLog = document.getElementById('bCopyLog');
  if (bCopyLog) bCopyLog.onclick = async () => {
    await navigator.clipboard.writeText(r.log_tail || '');
    toast('Copied halo.log tail');
  };
  const bWrap = document.getElementById('bWrap');
  if (bWrap) bWrap.onclick = () => {
    wrapLog = !wrapLog;
    bWrap.classList.toggle('on', wrapLog);
    document.getElementById('logBody').classList.toggle('wrap', wrapLog);
  };
  document.getElementById('bToggle').onclick = async () => {
    await fetch('/api/reports/' + r.id, { method: 'PATCH', headers: {'Content-Type':'application/json'}, body: JSON.stringify({ status: nextStatus }) });
    toast(nextStatus === 'fixed' ? 'Marked as fixed' : 'Reopened report');
    load();
  };
  const bIgn = document.getElementById('bIgnore');
  if (bIgn) bIgn.onclick = async () => {
    await fetch('/api/reports/' + r.id, { method: 'PATCH', headers: {'Content-Type':'application/json'}, body: JSON.stringify({ status: 'ignored' }) });
    toast('Marked as ignored');
    load();
  };
  document.getElementById('bDel').onclick = async () => {
    if (!confirm('Delete report #' + r.id + '?')) return;
    await fetch('/api/reports/' + r.id, { method: 'DELETE' });
    selectedId = null;
    toast('Deleted report #' + r.id);
    load();
  };
}
function spec(k, v) { return '<div class="spec"><div class="k">' + esc(k) + '</div><div class="v">' + esc(v) + '</div></div>'; }

document.querySelectorAll('#statusTabs button').forEach(b => {
  b.onclick = () => {
    curStatus = b.dataset.st;
    document.querySelectorAll('#statusTabs button').forEach(x => x.classList.toggle('on', x === b));
    load();
  };
});
document.querySelectorAll('#kindTabs button').forEach(b => {
  b.onclick = () => {
    curKind = b.dataset.kd;
    document.querySelectorAll('#kindTabs button').forEach(x => x.classList.toggle('on', x === b));
    load();
  };
});
document.getElementById('q').oninput = applyFilter;
document.getElementById('verFilter').onchange = applyFilter;
document.getElementById('osFilter').onchange = applyFilter;
document.getElementById('btnRefresh').onclick = () => load(false);
document.getElementById('btnAuto').onclick = () => {
  autoRefresh = !autoRefresh;
  const b = document.getElementById('btnAuto');
  b.classList.toggle('on', autoRefresh);
  b.textContent = autoRefresh ? 'Auto: 60s' : 'Auto: Off';
  clearInterval(autoTimer);
  if (autoRefresh) autoTimer = setInterval(() => load(true), 60000);
};
document.getElementById('btnExport').onclick = () => {
  const blob = new Blob([JSON.stringify(filtered, null, 2)], { type: 'application/json' });
  const a = document.createElement('a');
  a.href = URL.createObjectURL(blob);
  a.download = 'halo-reports-' + new Date().toISOString().slice(0, 10) + '.json';
  a.click();
  URL.revokeObjectURL(a.href);
  toast('Exported ' + filtered.length + ' reports');
};
async function runBulk(action) {
  const ids = [...checkedIds];
  if (!ids.length) return;
  if (action === 'delete' && !confirm('Delete ' + ids.length + ' selected reports?')) return;
  const r = await fetch('/api/reports/bulk', {
    method: 'POST', headers: {'Content-Type':'application/json'},
    body: JSON.stringify({ ids, action })
  });
  if (r.ok) {
    checkedIds.clear();
    syncBulkBar();
    toast('Updated ' + ids.length + ' reports');
    load(false);
  }
}
document.getElementById('bulkFixed').onclick = () => runBulk('fixed');
document.getElementById('bulkIgnore').onclick = () => runBulk('ignored');
document.getElementById('bulkDel').onclick = () => runBulk('delete');
document.getElementById('bulkClear').onclick = () => { checkedIds.clear(); syncBulkBar(); renderList(); };
document.getElementById('btnLogout').onclick = async () => { await fetch('/logout', { method: 'POST' }); location.reload(); };
const IDLE_LOGOUT_MS = 15 * 60 * 1000;
const IDLE_WARN_MS = 60 * 1000;
let idleTimer, warnTimer, countdownTimer;
function resetIdle() {
  clearTimeout(idleTimer);
  clearTimeout(warnTimer);
  clearInterval(countdownTimer);
  document.getElementById('idleWarn').classList.remove('show');
  warnTimer = setTimeout(() => {
    let left = Math.ceil(IDLE_WARN_MS / 1000);
    const msg = document.getElementById('idleMsg');
    msg.textContent = 'Session expires in ' + left + 's due to inactivity.';
    document.getElementById('idleWarn').classList.add('show');
    countdownTimer = setInterval(() => {
      left = Math.max(0, left - 1);
      msg.textContent = 'Session expires in ' + left + 's due to inactivity.';
    }, 1000);
  }, IDLE_LOGOUT_MS - IDLE_WARN_MS);
  idleTimer = setTimeout(async () => {
    try { await fetch('/logout', { method: 'POST' }); } catch (_) {}
    location.reload();
  }, IDLE_LOGOUT_MS);
}
document.getElementById('btnStay').onclick = resetIdle;
['mousemove', 'mousedown', 'keydown', 'scroll', 'touchstart'].forEach(ev =>
  document.addEventListener(ev, resetIdle, { passive: true })
);
resetIdle();
document.addEventListener('keydown', (e) => {
  if (e.target.tagName === 'INPUT' || e.target.tagName === 'SELECT') return;
  if (e.key === '/') { e.preventDefault(); document.getElementById('q').focus(); }
  else if (e.key === 'r') load(false);
  else if ((e.key === 'j' || e.key === 'ArrowDown') && filtered.length) {
    const idx = filtered.findIndex(x => x.id === selectedId);
    selectedId = filtered[Math.min(filtered.length - 1, idx + 1)].id;
    syncUrl(); renderList(); renderDetail();
  } else if ((e.key === 'k' || e.key === 'ArrowUp') && filtered.length) {
    const idx = filtered.findIndex(x => x.id === selectedId);
    selectedId = filtered[Math.max(0, idx - 1)].id;
    syncUrl(); renderList(); renderDetail();
  }
});
load(false);
</script>
</body></html>`;

export default {
  async fetch(req, env) {
    const url = new URL(req.url);
    const path = url.pathname;

    if (req.method === "POST" && path === "/api/report") {
      const len = Number(req.headers.get("content-length") || "0");
      if (len > MAX_BODY_BYTES) return json({ ok: false, error: "payload too large" }, 413);
      const raw = await req.text();
      if (raw.length > MAX_BODY_BYTES) return json({ ok: false, error: "payload too large" }, 413);
      let body;
      try { body = JSON.parse(raw); } catch { return json({ ok: false, error: "invalid json" }, 400); }

      const ip = req.headers.get("CF-Connecting-IP") || "unknown";
      const ipHash = (await sha256Hex(`${ip}:${env.SESSION_SECRET || "salt"}`)).slice(0, 16);
      const recent = await env.DB.prepare(
        "SELECT COUNT(*) AS n FROM reports WHERE ip_hash = ?1 AND created_at > datetime('now', '-1 hour')"
      ).bind(ipHash).first();
      if ((recent?.n || 0) >= 15) return json({ ok: false, error: "rate limited" }, 429);

      const VALID_KINDS = ["crash", "anomaly", "bug", "feature", "feedback"];
      const kind = VALID_KINDS.includes(body.kind) ? body.kind : "feedback";
      const appVersion = clip(body.app_version, 40);
      const osVersion = clip(body.os_version, 120);
      const cpu = clip(body.cpu, 160);
      const gpu = clip(body.gpu, 160);
      const ramGb = Number.isFinite(Number(body.ram_gb)) ? Math.max(0, Math.min(4096, Number(body.ram_gb))) : 0;
      const display = clip(body.display, 120);
      const crashCode = clip(body.crash_code, 64);
      const crashAddr = clip(body.crash_addr, 120);
      const note = clip(body.note, 2000);
      const logTail = clip(body.log_tail, 12000);

      const res = await env.DB.prepare(
        `INSERT INTO reports (kind, app_version, os_version, cpu, gpu, ram_gb, display, crash_code, crash_addr, note, log_tail, ip_hash)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)`
      ).bind(kind, appVersion, osVersion, cpu, gpu, ramGb, display, crashCode, crashAddr, note, logTail, ipHash).run();

      return json({ ok: true, id: res.meta?.last_row_id ?? 0 }, 201);
    }

    if (req.method === "POST" && path === "/login") {
      const ip = req.headers.get("CF-Connecting-IP") || "unknown";
      const lim = checkLoginLimit(ip);
      if (!lim.ok) {
        return json({ ok: false, error: "too many attempts" }, 429, { "Retry-After": String(lim.retryAfter) });
      }
      let body;
      try { body = await req.json(); } catch { return json({ ok: false }, 400); }
      if (!env.ADMIN_PASSWORD || !safeEq(String(body.password || ""), env.ADMIN_PASSWORD)) {
        recordLoginFail(ip);
        return json({ ok: false, error: "unauthorized" }, 401);
      }
      loginAttempts.delete(ip);
      const tok = await makeSessionToken(env);
      return json({ ok: true }, 200, {
        "Set-Cookie": `${COOKIE_NAME}=${encodeURIComponent(tok)}; HttpOnly; Secure; SameSite=Lax; Path=/; Max-Age=${SESSION_TTL_SEC}`,
      });
    }

    if (req.method === "POST" && path === "/logout") {
      return json({ ok: true }, 200, {
        "Set-Cookie": `${COOKIE_NAME}=; HttpOnly; Secure; SameSite=Lax; Path=/; Max-Age=0`,
      });
    }

    if (req.method === "GET" && path === "/") {
      return (await isAuthed(req, env)) ? html(DASH_HTML) : html(LOGIN_HTML);
    }

    if (path.startsWith("/api/reports")) {
      if (!(await isAuthed(req, env))) return json({ ok: false, error: "unauthorized" }, 401);

      if (req.method === "GET" && path === "/api/reports") {
        const status = url.searchParams.get("status") || "all";
        const kind = url.searchParams.get("kind") || "all";
        const conds = [];
        const binds = [];
        if (["open", "fixed", "ignored"].includes(status)) { conds.push(`status = ?${binds.length + 1}`); binds.push(status); }
        if (["crash", "anomaly", "bug", "feature", "feedback"].includes(kind)) { conds.push(`kind = ?${binds.length + 1}`); binds.push(kind); }
        const where = conds.length ? `WHERE ${conds.join(" AND ")}` : "";
        const rows = await env.DB.prepare(`SELECT * FROM reports ${where} ORDER BY id DESC LIMIT 200`).bind(...binds).all();
        const stats = await env.DB.prepare(
          `SELECT COUNT(*) AS total,
                  SUM(CASE WHEN status = 'open' THEN 1 ELSE 0 END) AS open,
                  SUM(CASE WHEN kind = 'crash' AND status = 'open' THEN 1 ELSE 0 END) AS crashes,
                  SUM(CASE WHEN kind = 'anomaly' AND status = 'open' THEN 1 ELSE 0 END) AS anomalies,
                  SUM(CASE WHEN created_at > datetime('now', '-24 hours') THEN 1 ELSE 0 END) AS today
           FROM reports`
        ).first();
        return json({ ok: true, reports: rows.results || [], stats: stats || {} });
      }

      if (req.method === "POST" && path === "/api/reports/bulk") {
        let body;
        try { body = await req.json(); } catch { return json({ ok: false }, 400); }
        const ids = Array.isArray(body.ids) ? body.ids.map(Number).filter(n => Number.isInteger(n) && n > 0).slice(0, 100) : [];
        const action = String(body.action || "");
        if (!ids.length) return json({ ok: false, error: "no ids" }, 400);
        const placeholders = ids.map((_, i) => `?${i + 1}`).join(",");
        if (action === "delete") {
          await env.DB.prepare(`DELETE FROM reports WHERE id IN (${placeholders})`).bind(...ids).run();
        } else if (["open", "fixed", "ignored"].includes(action)) {
          await env.DB.prepare(`UPDATE reports SET status = ?1 WHERE id IN (${ids.map((_, i) => `?${i + 2}`).join(",")})`).bind(action, ...ids).run();
        } else {
          return json({ ok: false, error: "bad action" }, 400);
        }
        return json({ ok: true, count: ids.length });
      }

      const m = path.match(/^\/api\/reports\/(\d+)$/);
      if (m) {
        const id = Number(m[1]);
        if (req.method === "PATCH") {
          let body;
          try { body = await req.json(); } catch { return json({ ok: false }, 400); }
          const st = body.status;
          if (!["open", "fixed", "ignored"].includes(st)) return json({ ok: false, error: "bad status" }, 400);
          await env.DB.prepare("UPDATE reports SET status = ?1 WHERE id = ?2").bind(st, id).run();
          return json({ ok: true });
        }
        if (req.method === "DELETE") {
          await env.DB.prepare("DELETE FROM reports WHERE id = ?1").bind(id).run();
          return json({ ok: true });
        }
      }
    }

    return new Response("Not found", { status: 404 });
  },
};
