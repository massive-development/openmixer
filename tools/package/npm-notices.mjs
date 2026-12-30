#!/usr/bin/env node
// Writes the npm half of THIRD-PARTY-NOTICES.txt from the locked front-end tree.
// Reads crates/om-ui-tauri/web/package-lock.json (every locked package, so the list does not
// depend on which optional platform bindings were installed) and includes each package's
// licence file from node_modules when it is present.
//
//   node tools/package/npm-notices.mjs [web-dir]
import { createHash } from 'node:crypto';
import { existsSync, readdirSync, readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';

const webDir = resolve(process.argv[2] ?? 'crates/om-ui-tauri/web');
const lock = JSON.parse(readFileSync(join(webDir, 'package-lock.json'), 'utf8'));
const entries = Object.entries(lock.packages ?? {})
  .filter(([path]) => path.startsWith('node_modules/'))
  .map(([path, info]) => ({
    path,
    name: path.slice('node_modules/'.length),
    version: info.version ?? '',
    license: info.license ?? 'UNKNOWN',
    resolved: info.resolved ?? '',
    dev: Boolean(info.dev),
  }))
  .sort((a, b) => a.name.localeCompare(b.name) || a.version.localeCompare(b.version));

const LICENSE_FILE = /^(licen[sc]e|licence|copying|notice)(\.|$|-)/i;

function licenceText(entry) {
  const dir = join(webDir, entry.path);
  if (!existsSync(dir)) return null;
  const files = readdirSync(dir)
    .filter((name) => LICENSE_FILE.test(name))
    .sort();
  return files.map((name) => ({ name, text: readFileSync(join(dir, name), 'utf8').trim() }));
}

console.log(`npm packages (${entries.length} locked, from crates/om-ui-tauri/web/package-lock.json)`);
console.log('');
for (const entry of entries) {
  const used = entry.dev ? 'development' : 'runtime';
  console.log('='.repeat(80));
  console.log(`${entry.name} ${entry.version} — ${entry.license} (${used})`);
  if (entry.resolved) console.log(`Source: ${entry.resolved}`);
  const texts = licenceText(entry);
  if (texts === null) {
    console.log('Licence file: not installed on this platform; the SPDX identifier above is the declaration.');
  } else if (texts.length === 0) {
    console.log('Licence file: none shipped in the package directory; the SPDX identifier above is the declaration.');
  } else {
    for (const { name, text } of texts) {
      console.log(`--- ${name} ---`);
      console.log(text);
    }
  }
  console.log('');
}
// A deterministic digest comment lets the legal guard spot a stale npm section without a diff.
const digest = createHash('sha256')
  .update(entries.map((e) => `${e.name}@${e.version}:${e.license}`).join('\n'))
  .digest('hex');
console.error(`npm-notices: ${entries.length} packages, digest ${digest}`);
