#!/usr/bin/env node
// Push the exported public tree (a local git commit) to GitHub main via the
// Git Data API. Avoids flaky large HTTPS git pushes on unstable networks.
//
// Usage: GITHUB_TOKEN=... node scripts/ci/push-public-release.mjs \
//          --clone .tmp/public-release --repo huayii/taromesh --base <sha>
import fs from 'node:fs';
import { execFileSync } from 'node:child_process';

function arg(name, fallback = '') {
  const i = process.argv.indexOf('--' + name);
  return i >= 0 && process.argv[i + 1] ? process.argv[i + 1] : fallback;
}
const clone = arg('clone', '.tmp/public-release');
const repo = arg('repo', 'huayii/taromesh');
const baseSha = arg('base');
const localBase = arg('local-base', baseSha);
const token = process.env.GITHUB_TOKEN || '';
if (!token) { console.error('GITHUB_TOKEN is required'); process.exit(2); }
if (!baseSha) { console.error('--base <remote main sha> is required'); process.exit(2); }
const git = (...a) => execFileSync('git', ['-C', clone, ...a], { encoding: 'utf8' }).trim();
const newSha = git('rev-parse', 'HEAD');
const localTree = git('rev-parse', 'HEAD^{tree}');
const msg = execFileSync('git', ['-C', clone, 'log', '-1', '--format=%B', 'HEAD'], { encoding: 'utf8' }).trim();
const headers = { Authorization: 'Bearer ' + token, Accept: 'application/vnd.github+json', 'Content-Type': 'application/json', 'User-Agent': 'taromesh-release' };
async function api(path, opt = {}) {
  for (let attempt = 1; attempt <= 5; attempt++) {
    try {
      const r = await fetch('https://api.github.com/repos/' + repo + path, { headers, ...opt });
      if (r.status === 429 || r.status >= 500) throw new Error('http ' + r.status + ' ' + await r.text());
      if (!r.ok) throw Object.assign(new Error(path + ' ' + r.status + ' ' + await r.text()), { fatal: true });
      return await r.json();
    } catch (e) {
      if (e.fatal || attempt === 5) throw e;
      console.error('retry', attempt, path, String(e.message).slice(0, 120));
      await new Promise((resolve) => setTimeout(resolve, 1500 * attempt));
    }
  }
}
const ref = await api('/git/ref/heads/main');
if (ref.object.sha !== baseSha) throw new Error('remote main moved: ' + ref.object.sha + ' expected ' + baseSha);
const baseCommit = await api('/git/commits/' + baseSha);
if (baseCommit.tree.sha === localTree) {
  console.log('already up to date: ' + baseSha);
  console.log('RESULT_SHA=' + baseSha);
  process.exit(0);
}
const status = git('diff', '--name-status', '--no-renames', localBase, newSha);
const changed = status.split(/\r?\n/).filter(Boolean).map((line) => { const [st, ...rest] = line.split('\t'); return { st, path: rest.join('\t') }; });
const ls = git('ls-tree', '-r', newSha);
const info = new Map();
for (const line of ls.split(/\n/)) {
  if (!line) continue;
  const m = line.match(/^(\d+) blob ([0-9a-f]+)\t(.+)$/);
  if (m) info.set(m[3], { mode: m[1], sha: m[2] });
}
const tree = [];
let done = 0;
for (const { st, path } of changed) {
  if (st === 'D') {
    tree.push({ path, mode: '100644', type: 'blob', sha: null });
  } else {
    const i = info.get(path);
    if (!i) throw new Error('no tree entry ' + path);
    const buf = execFileSync('git', ['-C', clone, 'cat-file', 'blob', i.sha]);
    const blob = await api('/git/blobs', { method: 'POST', body: JSON.stringify({ content: buf.toString('base64'), encoding: 'base64' }) });
    if (blob.sha !== i.sha) throw new Error('blob sha mismatch ' + path);
    tree.push({ path, mode: i.mode, type: 'blob', sha: blob.sha });
  }
  done++;
  if (done % 25 === 0) console.log('blobs', done + '/' + changed.length);
}
console.log('creating tree with', tree.length, 'entries');
const newTree = await api('/git/trees', { method: 'POST', body: JSON.stringify({ base_tree: baseCommit.tree.sha, tree }) });
if (newTree.sha !== localTree) throw new Error('tree mismatch ' + newTree.sha + ' local ' + localTree);
const date = new Date().toISOString();
const author = { name: process.env.GIT_AUTHOR_NAME || 'TaroMesh Release', email: process.env.GIT_AUTHOR_EMAIL || 'taromesh-release@users.noreply.github.com', date };
const commit = await api('/git/commits', { method: 'POST', body: JSON.stringify({ message: msg, tree: newTree.sha, parents: [baseSha], author, committer: author }) });
const patched = await api('/git/refs/heads/main', { method: 'PATCH', body: JSON.stringify({ sha: commit.sha, force: false }) });
console.log('main ->', patched.object.sha);
console.log('RESULT_SHA=' + patched.object.sha);