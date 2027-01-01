#!/usr/bin/env node
// Push only taromesh-web/** changes to GitHub main via the Git Data API.
// Avoids a full git clone/fetch (which can stall on slow networks).
//
// Usage: GITHUB_TOKEN=... node scripts/ci/push-web-deploy.mjs \
//          --source dist/open-source/taromesh-web --repo huayii/taromesh --message "deploy(web): ..."
import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";

function arg(name, fallback = "") {
  const i = process.argv.indexOf("--" + name);
  return i >= 0 && process.argv[i + 1] ? process.argv[i + 1] : fallback;
}
const source = arg("source");
const repo = arg("repo", "huayii/taromesh");
const message = arg("message", "deploy(web): update taromesh-web");
const token = process.env.GITHUB_TOKEN || "";
if (!token) { console.error("GITHUB_TOKEN is required"); process.exit(2); }
if (!source || !fs.existsSync(path.join(source, "package.json"))) {
  console.error("--source must point to the exported taromesh-web directory");
  process.exit(2);
}

const headers = {
  Authorization: "Bearer " + token,
  Accept: "application/vnd.github+json",
  "Content-Type": "application/json",
  "User-Agent": "taromesh-deploy-web",
};
async function api(apiPath, opt = {}) {
  for (let attempt = 1; attempt <= 5; attempt++) {
    try {
      const r = await fetch("https://api.github.com/repos/" + repo + apiPath, { headers, ...opt });
      const text = await r.text();
      if (r.status === 429 || r.status >= 500) throw new Error("http " + r.status + " " + text.slice(0, 300));
      if (!r.ok) throw Object.assign(new Error(apiPath + " " + r.status + " " + text.slice(0, 300)), { fatal: true });
      return text ? JSON.parse(text) : {};
    } catch (e) {
      if (e.fatal || attempt === 5) throw e;
      console.error("retry", attempt, apiPath, String(e.message).slice(0, 120));
      await new Promise((resolve) => setTimeout(resolve, 1500 * attempt));
    }
  }
}

function blobSha(buffer) {
  return crypto.createHash("sha1").update("blob " + buffer.length + "\0").update(buffer).digest("hex");
}
function walk(dir, prefix = "") {
  const out = new Map();
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    if ([".next", "node_modules", ".vercel", ".edgeone", ".DS_Store"].includes(entry.name)) continue;
    const full = path.join(dir, entry.name);
    const rel = prefix ? prefix + "/" + entry.name : entry.name;
    if (entry.isDirectory()) {
      for (const [k, v] of walk(full, rel)) out.set(k, v);
    } else if (entry.isFile()) {
      out.set("taromesh-web/" + rel.replace(/\\/g, "/"), full);
    }
  }
  return out;
}

const ref = await api("/git/ref/heads/main");
const baseSha = ref.object.sha;
const baseCommit = await api("/git/commits/" + baseSha);
const rootTree = await api("/git/trees/" + baseCommit.tree.sha + "?recursive=1");
if (rootTree.truncated) throw new Error("remote tree is truncated; refusing partial push");

const remote = new Map();
for (const entry of rootTree.tree) {
  if (entry.type === "blob" && entry.path.startsWith("taromesh-web/")) remote.set(entry.path, entry);
}
const local = walk(source);

const changes = [];
let uploaded = 0;
for (const [repoPath, full] of [...local.entries()].sort(([a], [b]) => a.localeCompare(b))) {
  const buf = fs.readFileSync(full);
  const sha = blobSha(buf);
  const old = remote.get(repoPath);
  if (old && old.sha === sha) continue;
  const blob = await api("/git/blobs", {
    method: "POST",
    body: JSON.stringify({ content: buf.toString("base64"), encoding: "base64" }),
  });
  if (blob.sha !== sha) throw new Error("blob sha mismatch " + repoPath);
  changes.push({ path: repoPath, mode: old?.mode || "100644", type: "blob", sha });
  uploaded++;
}
for (const [repoPath, old] of remote) {
  if (!local.has(repoPath)) {
    changes.push({ path: repoPath, mode: old.mode || "100644", type: "blob", sha: null });
  }
}
if (changes.length === 0) {
  console.log("taromesh-web already up to date:", baseSha);
  console.log("RESULT_SHA=" + baseSha);
  console.log("CHANGED=0");
  process.exit(0);
}
console.log("uploaded blobs:", uploaded, "tree entries:", changes.length);
const newTree = await api("/git/trees", {
  method: "POST",
  body: JSON.stringify({ base_tree: baseCommit.tree.sha, tree: changes }),
});
const date = new Date().toISOString();
const author = {
  name: process.env.GIT_AUTHOR_NAME || "TaroMesh Release",
  email: process.env.GIT_AUTHOR_EMAIL || "taromesh-release@users.noreply.github.com",
  date,
};
const commit = await api("/git/commits", {
  method: "POST",
  body: JSON.stringify({ message, tree: newTree.sha, parents: [baseSha], author, committer: author }),
});
const patched = await api("/git/refs/heads/main", {
  method: "PATCH",
  body: JSON.stringify({ sha: commit.sha, force: false }),
});
console.log("main ->", patched.object.sha);
console.log("RESULT_SHA=" + patched.object.sha);
console.log("CHANGED=" + changes.length);
