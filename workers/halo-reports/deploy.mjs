import fs from "node:fs";
import crypto from "node:crypto";

const cfEnv = {};
for (const line of fs.readFileSync("C:\\work\\secrets\\cf-agv.env", "utf8").split(/\r?\n/)) {
  const m = line.match(/^([^#=]+)=(.*)$/);
  if (m) cfEnv[m[1].trim()] = m[2].trim().replace(/^["']|["']$/g, "");
}
const acct = cfEnv.CLOUDFLARE_ACCOUNT_ID;
const tok = cfEnv.CLOUDFLARE_API_TOKEN;
const secPath = "C:\\work\\secrets\\cf-halo-reports.env";

let adminPw = "";
let sessSec = "";
if (fs.existsSync(secPath)) {
  for (const line of fs.readFileSync(secPath, "utf8").split(/\r?\n/)) {
    const m = line.match(/^([^#=]+)=(.*)$/);
    if (m && m[1].trim() === "ADMIN_PASSWORD") adminPw = m[2].trim();
    if (m && m[1].trim() === "SESSION_SECRET") sessSec = m[2].trim();
  }
}
if (!adminPw) adminPw = crypto.randomBytes(12).toString("base64url");
if (!sessSec) sessSec = crypto.randomBytes(32).toString("hex");

const projectName = "halo-island";
const d1Id = "8770a5ec-0289-49e5-a5d7-517351e8e712";
const auth = { Authorization: `Bearer ${tok}` };

const deployCfg = {
  production: {
    compatibility_date: "2025-05-01",
    d1_databases: { DB: { id: d1Id } },
    env_vars: {
      ADMIN_PASSWORD: { type: "secret_text", value: adminPw },
      SESSION_SECRET: { type: "secret_text", value: sessSec },
    },
  },
};

let projRes = await fetch(`https://api.cloudflare.com/client/v4/accounts/${acct}/pages/projects/${projectName}`, { headers: auth });
let projJson = await projRes.json();
if (!projJson.success) {
  projRes = await fetch(`https://api.cloudflare.com/client/v4/accounts/${acct}/pages/projects`, {
    method: "POST",
    headers: { ...auth, "Content-Type": "application/json" },
    body: JSON.stringify({ name: projectName, production_branch: "main", deployment_configs: deployCfg }),
  });
  projJson = await projRes.json();
} else {
  projRes = await fetch(`https://api.cloudflare.com/client/v4/accounts/${acct}/pages/projects/${projectName}`, {
    method: "PATCH",
    headers: { ...auth, "Content-Type": "application/json" },
    body: JSON.stringify({ deployment_configs: deployCfg }),
  });
  projJson = await projRes.json();
}
console.log("PROJECT_OK=" + projJson.success, projJson.success ? projJson.result.subdomain : JSON.stringify(projJson.errors));
if (!projJson.success) process.exit(1);

const liveUrl = `https://${projJson.result.subdomain}`;
fs.writeFileSync(secPath, `REPORT_URL=${liveUrl}\nADMIN_PASSWORD=${adminPw}\nSESSION_SECRET=${sessSec}\n`);

const code = fs.readFileSync("workers/halo-reports/worker.js", "utf8");
const fd = new FormData();
fd.append("manifest", "{}");
fd.append("branch", "main");
fd.append("_worker.js", new Blob([code], { type: "application/javascript+module" }), "_worker.js");

const depRes = await fetch(`https://api.cloudflare.com/client/v4/accounts/${acct}/pages/projects/${projectName}/deployments`, {
  method: "POST",
  headers: auth,
  body: fd,
});
const depJson = await depRes.json();
console.log("DEPLOY_OK=" + depJson.success, depJson.success ? depJson.result.url : JSON.stringify(depJson.errors));
if (!depJson.success) process.exit(1);

await new Promise((r) => setTimeout(r, 3000));
const r3 = await fetch(liveUrl + "/");
console.log("LIVE_GET=" + r3.status, "URL=" + liveUrl);
