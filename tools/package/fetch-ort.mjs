#!/usr/bin/env node
// Fetches the pinned official ONNX Runtime CPU build for the packaging target, verifies its
// SHA-256 and stages the single library plus Microsoft's licence files for `tauri bundle`.
// Nothing is committed: the archive is cached under target/onnxruntime-cache.
//
//   node tools/package/fetch-ort.mjs --triple x86_64-unknown-linux-gnu --stage target/onnxruntime/x86_64-unknown-linux-gnu
//   [--manifest resources/models/htdemucs.manifest.json]
//
// Writes <stage>/tauri-config.json, a Tauri config fragment that bundles the library as a
// resource (Linux/Windows) or a signed macOS framework, with licenses/onnxruntime/ and, when
// given, the model manifest under models/ (the app looks there, beside its library folder).
import { createHash } from 'node:crypto';
import { spawnSync } from 'node:child_process';
import { createWriteStream, existsSync, mkdirSync, readdirSync, readFileSync, rmSync, copyFileSync, statSync, writeFileSync } from 'node:fs';
import { basename, dirname, join, resolve } from 'node:path';
import { Readable } from 'node:stream';
import { pipeline } from 'node:stream/promises';

// Verified 2026-12-30 from github.com/microsoft/onnxruntime/releases/tag/v1.23.2.
// The Linux libraries need GLIBC 2.27 (packages target 2.35/2.36), the macOS libraries are built
// for macOS 13.4 (the bundle's minimumSystemVersion) and 1.23.2 supports ORT_ENABLE_LAYOUT (3)
// and exits cleanly with ort's dynamic loader; 1.19/1.20 crashed at exit in the om-stems tests.
export const ORT_VERSION = '1.23.2';
const SOURCES = {
  'x86_64-unknown-linux-gnu': {
    asset: 'onnxruntime-linux-x64-1.23.2.tgz',
    root: 'onnxruntime-linux-x64-1.23.2',
    sha256: '1fa4dcaef22f6f7d5cd81b28c2800414350c10116f5fdd46a2160082551c5f9b',
    os: 'linux',
    library: 'libonnxruntime.so.1',
    pick: /^libonnxruntime\.so\.\d+\.\d+\.\d+$/,
  },
  'aarch64-unknown-linux-gnu': {
    asset: 'onnxruntime-linux-aarch64-1.23.2.tgz',
    root: 'onnxruntime-linux-aarch64-1.23.2',
    sha256: '7c63c73560ed76b1fac6cff8204ffe34fe180e70d6582b5332ec094810241e5c',
    os: 'linux',
    library: 'libonnxruntime.so.1',
    pick: /^libonnxruntime\.so\.\d+\.\d+\.\d+$/,
  },
  'aarch64-apple-darwin': {
    asset: 'onnxruntime-osx-arm64-1.23.2.tgz',
    root: 'onnxruntime-osx-arm64-1.23.2',
    sha256: 'b4d513ab2b26f088c66891dbbc1408166708773d7cc4163de7bdca0e9bbb7856',
    os: 'macos',
    library: 'libonnxruntime.dylib',
    pick: /^libonnxruntime\.\d+\.\d+\.\d+\.dylib$/,
  },
  'x86_64-apple-darwin': {
    asset: 'onnxruntime-osx-x86_64-1.23.2.tgz',
    root: 'onnxruntime-osx-x86_64-1.23.2',
    sha256: 'd10359e16347b57d9959f7e80a225a5b4a66ed7d7e007274a15cae86836485a6',
    os: 'macos',
    library: 'libonnxruntime.dylib',
    pick: /^libonnxruntime\.\d+\.\d+\.\d+\.dylib$/,
  },
  'x86_64-pc-windows-msvc': {
    asset: 'onnxruntime-win-x64-1.23.2.zip',
    root: 'onnxruntime-win-x64-1.23.2',
    sha256: '0b38df9af21834e41e73d602d90db5cb06dbd1ca618948b8f1d66d607ac9f3cd',
    os: 'windows',
    library: 'onnxruntime.dll',
    pick: /^onnxruntime\.dll$/,
  },
  'aarch64-pc-windows-msvc': {
    asset: 'onnxruntime-win-arm64-1.23.2.zip',
    root: 'onnxruntime-win-arm64-1.23.2',
    sha256: '1cfe88b6435df3b5fb0e9f6bd7d6f5df1e887b6174de7f6e2a47bab956f3f168',
    os: 'windows',
    library: 'onnxruntime.dll',
    pick: /^onnxruntime\.dll$/,
  },
};

function parseArgs(argv) {
  const args = { root: process.cwd(), stage: null, triple: null, manifest: null };
  for (let i = 0; i < argv.length; i++) {
    const key = argv[i];
    if (key === '--root') args.root = resolve(argv[++i]);
    else if (key === '--stage') args.stage = resolve(argv[++i]);
    else if (key === '--triple') args.triple = argv[++i];
    else if (key === '--manifest') args.manifest = resolve(argv[++i]);
    else throw new Error(`unknown argument ${key}`);
  }
  if (!args.triple || !args.stage) throw new Error('usage: fetch-ort.mjs --triple TRIPLE --stage DIR [--root DIR]');
  return args;
}

async function sha256File(path) {
  const hash = createHash('sha256');
  const stream = await import('node:fs').then((fs) => fs.createReadStream(path));
  for await (const chunk of stream) hash.update(chunk);
  return hash.digest('hex');
}

async function download(url, destination) {
  const response = await fetch(url, { redirect: 'follow' });
  if (!response.ok || !response.body) throw new Error(`GET ${url}: HTTP ${response.status}`);
  const hash = createHash('sha256');
  const out = createWriteStream(destination);
  const body = Readable.fromWeb(response.body);
  body.on('data', (chunk) => hash.update(chunk));
  await pipeline(body, out);
  return hash.digest('hex');
}

function find(dir, matcher, files = []) {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const full = join(dir, entry.name);
    if (entry.isDirectory()) find(full, matcher, files);
    else if (entry.isFile() && matcher(full)) files.push(full);
  }
  return files;
}

async function main() {
  const { root, stage, triple, manifest } = parseArgs(process.argv.slice(2));
  const source = SOURCES[triple];
  if (!source) {
    throw new Error(`no pinned ONNX Runtime build for ${triple}; supported: ${Object.keys(SOURCES).join(', ')}`);
  }
  const cacheDir = join(root, 'target', 'onnxruntime-cache');
  mkdirSync(cacheDir, { recursive: true });
  const archive = join(cacheDir, source.asset);
  const url = `https://github.com/microsoft/onnxruntime/releases/download/v${ORT_VERSION}/${source.asset}`;
  let hash = existsSync(archive) ? await sha256File(archive) : '';
  if (hash !== source.sha256) {
    if (existsSync(archive)) rmSync(archive);
    const partial = `${archive}.partial`;
    hash = await download(url, partial);
    if (hash !== source.sha256) {
      rmSync(partial);
      throw new Error(`${source.asset}: sha256 ${hash} does not match pin ${source.sha256}`);
    }
    copyFileSync(partial, archive);
    rmSync(partial);
  }
  const extract = join(root, 'target', 'onnxruntime-extract', triple);
  rmSync(extract, { recursive: true, force: true });
  mkdirSync(extract, { recursive: true });
  const tarArgs = source.asset.endsWith('.zip') ? ['-xf', archive, '-C', extract] : ['-xzf', archive, '-C', extract];
  const tar = spawnSync('tar', tarArgs, { stdio: 'inherit' });
  if (tar.error || tar.status !== 0) throw new Error(`cannot extract ${source.asset} (tar ${tar.status ?? tar.error})`);

  const extractedRoot = join(extract, source.root);
  const libraries = find(join(extractedRoot, 'lib'), (path) => source.pick.test(basename(path)));
  if (libraries.length !== 1) throw new Error(`${source.asset}: expected one runtime library, found ${libraries.length}`);
  const licence = join(extractedRoot, 'LICENSE');
  const thirdParty = join(extractedRoot, 'ThirdPartyNotices.txt');
  for (const file of [licence, thirdParty]) {
    if (!statSync(file).isFile()) throw new Error(`${source.asset}: missing ${file}`);
  }

  rmSync(stage, { recursive: true, force: true });
  mkdirSync(stage, { recursive: true });
  const libraryPath = join(stage, source.library);
  copyFileSync(libraries[0], libraryPath);
  copyFileSync(licence, join(stage, 'LICENSE'));
  copyFileSync(thirdParty, join(stage, 'ThirdPartyNotices.txt'));

  const config = { bundle: { resources: {} } };
  for (const name of ['LICENSE', 'ThirdPartyNotices.txt']) {
    config.bundle.resources[join(stage, name)] = `licenses/onnxruntime/${name}`;
  }
  if (source.os === 'macos') {
    // Tauri copies macOS frameworks into Contents/Frameworks and signs them with the app.
    config.bundle.macOS = { frameworks: [libraryPath] };
  } else {
    // Linux resource dir (/usr/lib/OpenMixer) and Windows next to openmixer.exe.
    config.bundle.resources[libraryPath] = source.library;
  }
  if (manifest) {
    if (!existsSync(manifest)) throw new Error(`manifest not found: ${manifest}`);
    config.bundle.resources[manifest] = `models/htdemucs.manifest.json`;
    console.log(`fetch-ort: staged model manifest ${manifest}`);
  } else {
    console.log('fetch-ort: no model manifest supplied (--manifest); the app falls back to one beside the library or in app resources');
  }
  const configPath = join(stage, 'tauri-config.json');
  writeFileSync(configPath, `${JSON.stringify(config, null, 2)}\n`);
  console.log(`fetch-ort: staged ONNX Runtime ${ORT_VERSION} ${triple} at ${stage}`);
  console.log(`fetch-ort: config ${configPath}`);
}

main().catch((error) => {
  console.error(`fetch-ort: ${error.message}`);
  process.exit(1);
});
