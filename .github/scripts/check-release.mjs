#!/usr/bin/env node
// Checks a release's finished files before anything of it is public:
//
//   node .github/scripts/check-release.mjs <dist> <feeds> <version>
//
// <dist> holds the files of the versioned release, <feeds> the two update feeds
// (appcast.xml, latest-windows.json). They must be exactly the files a release has, each
// signature must verify with the public keys this release is built with, and both feeds must
// offer this version with these very files. It doesn't compare those keys with the ones in apps
// that are already installed: changing a key takes a release of its own (DIST-006). Prints the SHA-256 of every file on stdout, one
// `<sha256>  <dist|build>/<name>` per line: publish puts out nothing else. Anything wrong goes
// to stderr, all of it at once, and exits 1.
//
// The DMG's code signature and notarization can only be checked on a Mac: sign-macos does that
// (check-macos-dmg.sh) before it signs the DMG for the feed, and that signature is checked here.

import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

import { DOWNLOAD_BASE, platformKeys, verifyUpdaterSignature } from '../../apps/purepoint-windows/scripts/updater-feed.mjs';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');
const TARGETS = [
  'aarch64-unknown-linux-musl.tar.gz',
  'x86_64-unknown-linux-musl.tar.gz',
  'aarch64-pc-windows-msvc.zip',
  'x86_64-pc-windows-msvc.zip',
];

/** The scripts of a first install, as they are in this repository. */
const SCRIPTS = ['install.ps1', 'install.sh'];

/** The files of a release, with a .minisig for each archive and installer. */
export function releaseFiles(version) {
  const archives = [
    ...TARGETS.map((target) => `purepoint-${version}-${target}`),
    `PurePoint_${version}_arm64-setup.exe`,
    `PurePoint_${version}_x64-setup.exe`,
  ];
  return [
    `PurePoint-${version}.dmg`,
    `purepoint-${version}-pu-cli.cdx.json`,
    `purepoint-${version}-pu-engine.cdx.json`,
    ...SCRIPTS,
    ...archives.flatMap((file) => [file, `${file}.sha256`, `${file}.minisig`]),
  ].sort();
}

const sha256 = (file) => crypto.createHash('sha256').update(fs.readFileSync(file)).digest('hex');

/** The appcast as Sparkle reads it: signed as a whole, and one item for this DMG. */
function checkMacFeed({ dist, feeds, version, sparkleKey }) {
  const raw = fs.readFileSync(path.join(feeds, 'appcast.xml'));
  const xml = raw.toString('utf8');
  const spki = Buffer.concat([Buffer.from('302a300506032b6570032100', 'hex'), Buffer.from(sparkleKey, 'base64')]);
  const key = crypto.createPublicKey({ key: spki, format: 'der', type: 'spki' });
  const verifies = (content, signature) => crypto.verify(null, content, key, Buffer.from(signature ?? '', 'base64'));

  const own = /<!-- sparkle-signatures:\s*edSignature:\s*(\S+)\s*length:\s*(\d+)\s*-->\s*$/.exec(xml);
  if (!own || !verifies(raw.subarray(0, Number(own[2])), own[1]))
    throw new Error('the Mac feed is not signed with the key in the app');
  // What the signature covers, without the notes: they are free text.
  const feed = raw
    .subarray(0, Number(own[2]))
    .toString('utf8')
    .replace(/<description[\s\S]*?<\/description>/g, '');
  const only = (pattern, what) => {
    const found = [...feed.matchAll(pattern)];
    if (found.length !== 1) throw new Error(`the Mac feed has ${found.length} ${what}, not one`);
    return found[0][1];
  };
  only(/<item>()/g, 'items');
  const [major, minor, patch] = version.split('.').map(Number);
  const named = only(/<sparkle:shortVersionString>([^<]*)</g, 'versions');
  if (named !== version) throw new Error(`the Mac feed names ${named}, not ${version}`);
  const build = only(/<sparkle:version>([^<]*)</g, 'build numbers');
  if (build !== String(major * 10000 + minor * 100 + patch))
    throw new Error(`the Mac feed names build ${build}, which is not ${version}'s`);
  const name = `PurePoint-${version}.dmg`;
  const dmg = fs.readFileSync(path.join(dist, name));
  const enclosure = only(/<enclosure ([^>]*)>/g, 'downloads');
  const attribute = (key) => new RegExp(`(?:^|\\s)${key}="([^"]*)"`).exec(enclosure)?.[1];
  // GitHub ignores case in the repository's name, and the appcast writes it small.
  if (attribute('url')?.toLowerCase() !== `${DOWNLOAD_BASE}/v${version}/${name}`.toLowerCase())
    throw new Error('the Mac feed points at another file');
  if (attribute('length') !== String(dmg.length)) throw new Error('the Mac feed has another length than the DMG');
  if (!verifies(dmg, attribute('sparkle:edSignature')))
    throw new Error("the Mac feed's signature is not one of this DMG by the key in the app");
}

/** latest-windows.json as the app's updater reads it: both architectures, each its installer. */
function checkWindowsFeed({ dist, feeds, version, updaterKey }) {
  const feed = JSON.parse(fs.readFileSync(path.join(feeds, 'latest-windows.json'), 'utf8'));
  if (feed.version !== version) throw new Error(`the Windows feed names ${feed.version}, not ${version}`);
  const wanted = Object.fromEntries(['x64', 'arm64'].flatMap((arch) => platformKeys(arch).map((key) => [key, arch])));
  const platforms = Object.keys(feed.platforms ?? {}).sort();
  if (platforms.join() !== Object.keys(wanted).sort().join())
    throw new Error(`the Windows feed is for ${platforms.join(', ') || 'nothing'}`);
  for (const [platform, arch] of Object.entries(wanted)) {
    const { url, signature } = feed.platforms[platform];
    const name = `PurePoint_${version}_${arch}-setup.exe`;
    if (url !== `${DOWNLOAD_BASE}/v${version}/${name}`)
      throw new Error(`the Windows feed points at another file for ${platform}`);
    verifyUpdaterSignature({ pubkey: updaterKey, file: path.join(dist, name), signature, version });
  }
}

/** `<file>.minisig` as install.sh checks it: over this file, by the release key. */
function checkMinisig(file, releaseKey) {
  const pub = Buffer.from(releaseKey, 'base64');
  const lines = fs.readFileSync(`${file}.minisig`, 'utf8').split('\n');
  const signature = Buffer.from(lines[1] ?? '', 'base64');
  const comment = (lines[2] ?? '').replace(/^trusted comment: /, '');
  const key = crypto.createPublicKey({
    key: Buffer.concat([Buffer.from('302a300506032b6570032100', 'hex'), pub.subarray(10)]),
    format: 'der',
    type: 'spki',
  });
  const hash = crypto.createHash('blake2b512').update(fs.readFileSync(file)).digest();
  const sig = signature.subarray(10);
  if (
    signature.subarray(0, 2).toString() !== 'ED' ||
    !signature.subarray(2, 10).equals(pub.subarray(2, 10)) ||
    !crypto.verify(null, hash, key, sig) ||
    !crypto.verify(null, Buffer.concat([sig, Buffer.from(comment)]), key, Buffer.from(lines[3] ?? '', 'base64')) ||
    !comment.split('\t').includes(`file:${path.basename(file)}`)
  )
    throw new Error(`${path.basename(file)}.minisig is not a signature of it by the release key`);
}

/** Everything wrong with the files, and the SHA-256 list of what was looked at. */
export function checkRelease({ dist, feeds, version, sparkleKey, updaterKey, releaseKey }) {
  const problems = [];
  const attempt = (check) => {
    try {
      check();
    } catch (error) {
      problems.push(error.message);
    }
  };
  const compare = (dir, wanted) => {
    const found = fs.readdirSync(dir).sort();
    for (const file of wanted.filter((name) => !found.includes(name))) problems.push(`${file} is missing`);
    for (const file of found.filter((name) => !wanted.includes(name))) problems.push(`${file} does not belong to a release`);
    return found;
  };
  const files = compare(dist, releaseFiles(version));
  const feedFiles = compare(feeds, ['appcast.xml', 'latest-windows.json']);

  for (const file of files.filter((name) => name.endsWith('.sha256')))
    attempt(() => {
      const name = file.slice(0, -'.sha256'.length);
      if (fs.readFileSync(path.join(dist, file), 'utf8').trim() !== `${sha256(path.join(dist, name))}  ${name}`)
        throw new Error(`${file} is not the checksum of ${name}`);
    });
  for (const file of files.filter((name) => name.endsWith('.minisig')))
    attempt(() => checkMinisig(path.join(dist, file.slice(0, -'.minisig'.length)), releaseKey));
  for (const name of SCRIPTS.filter((script) => files.includes(script)))
    attempt(() => {
      if (!fs.readFileSync(path.join(dist, name)).equals(fs.readFileSync(path.join(ROOT, 'scripts', name))))
        throw new Error(`${name} is not the one in scripts/`);
    });
  attempt(() => checkMacFeed({ dist, feeds, version, sparkleKey }));
  attempt(() => checkWindowsFeed({ dist, feeds, version, updaterKey }));

  const sums = [
    ...files.map((name) => `${sha256(path.join(dist, name))}  dist/${name}`),
    ...feedFiles.map((name) => `${sha256(path.join(feeds, name))}  build/${name}`),
  ];
  return { problems, sums };
}

/** The public keys that are in the apps and in install.sh. */
function publicKeys() {
  const read = (file, pattern) => {
    const found = pattern.exec(fs.readFileSync(path.join(ROOT, file), 'utf8'));
    if (!found) throw new Error(`no public key in ${file}`);
    return found[1];
  };
  const updaterKey = process.env.TAURI_UPDATER_PUBKEY?.trim();
  if (!updaterKey) throw new Error('TAURI_UPDATER_PUBKEY is not set');
  return {
    sparkleKey: read('apps/purepoint-macos/Info.plist', /<key>SUPublicEDKey<\/key>\s*<string>([^<]+)</),
    releaseKey: read('scripts/install.sh', /^RELEASE_PUBLIC_KEY="(.*)"$/m),
    updaterKey,
  };
}

if (process.argv[1] && import.meta.url === pathToFileURL(fs.realpathSync(process.argv[1])).href) {
  try {
    const [dist, feeds, version] = process.argv.slice(2);
    if (!/^\d+\.\d+\.\d+$/.test(version ?? '')) throw new Error('usage: check-release.mjs <dist> <feeds> <X.Y.Z>');
    const { problems, sums } = checkRelease({ dist, feeds, version, ...publicKeys() });
    for (const problem of problems) console.error(`::error::${problem}`);
    if (problems.length > 0) process.exit(1);
    console.log(sums.join('\n'));
  } catch (error) {
    console.error(`::error::check-release: ${error.message}`);
    process.exit(1);
  }
}
