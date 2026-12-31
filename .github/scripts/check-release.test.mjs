// Makes a release with keys of its own, then breaks one thing at a time.
import assert from 'node:assert/strict';
import crypto from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { test } from 'node:test';

import { feedManifest } from '../../apps/purepoint-windows/scripts/updater-feed.mjs';
import { checkRelease, releaseFiles } from './check-release.mjs';

const VERSION = '9.8.7';
const DMG = `PurePoint-${VERSION}.dmg`;
const X64 = `PurePoint_${VERSION}_x64-setup.exe`;
const ZIP = `purepoint-${VERSION}-x86_64-pc-windows-msvc.zip`;

function newKey() {
  const { publicKey, privateKey } = crypto.generateKeyPairSync('ed25519');
  const raw = publicKey.export({ format: 'der', type: 'spki' }).subarray(-32);
  const id = crypto.createHash('sha256').update(raw).digest().subarray(0, 8);
  const minisign = Buffer.concat([Buffer.from('Ed'), id, raw]).toString('base64');
  return { privateKey, raw: raw.toString('base64'), id, minisign };
}
const [sparkle, updater, release, stranger] = [newKey(), newKey(), newKey(), newKey()];
const keys = {
  sparkleKey: sparkle.raw,
  updaterKey: Buffer.from(`untrusted comment: key\n${updater.minisign}\n`).toString('base64'),
  releaseKey: release.minisign,
};

function minisign(key, content, comment) {
  const sig = crypto.sign(null, crypto.createHash('blake2b512').update(content).digest(), key.privateKey);
  const global = crypto.sign(null, Buffer.concat([sig, Buffer.from(comment)]), key.privateKey);
  const line = Buffer.concat([Buffer.from('ED'), key.id, sig]).toString('base64');
  return `untrusted comment: signature\n${line}\ntrusted comment: ${comment}\n${global.toString('base64')}\n`;
}

function appcast(dmg, { version = VERSION, build = '90807', key = sparkle, feedKey = sparkle, url, extra = '' } = {}) {
  const signature = crypto.sign(null, dmg, key.privateKey).toString('base64');
  const address = url ?? `https://github.com/2witstudios/purepoint/releases/download/v${VERSION}/${DMG}`;
  const feed = Buffer.from(`<rss><channel><item>
<sparkle:version>${build}</sparkle:version>
<sparkle:shortVersionString>${version}</sparkle:shortVersionString>
<description sparkle:format="markdown">é &lt;item&gt; what's new</description>
<enclosure url="${address}" sparkle:edSignature="${signature}" length="${dmg.length}" type="application/octet-stream" />
</item>${extra}</channel></rss>
`);
  const own = crypto.sign(null, feed, feedKey.privateKey).toString('base64');
  return `${feed}<!-- sparkle-signatures:\nedSignature: ${own}\nlength: ${feed.length}\n-->\n`;
}

function windowsFeed(dist, { version = VERSION, signed = VERSION, key = updater, base } = {}) {
  const installers = ['x64', 'arm64'].map((arch) => {
    const file = `PurePoint_${VERSION}_${arch}-setup.exe`;
    const text = minisign(key, fs.readFileSync(path.join(dist, file)), `timestamp:1\tfile:${file}\tversion:${signed}`);
    return { arch, file, signature: Buffer.from(text).toString('base64') };
  });
  const feed = feedManifest({ version: VERSION, pubDate: new Date(0), installers, ...(base && { base }) });
  return { ...feed, version };
}

const script = (name) => fileURLToPath(new URL(`../../scripts/${name}`, import.meta.url));

/** What checkRelease finds wrong in a good release after `change`. */
function problems(change = () => {}) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'check-release-'));
  const [dist, feeds] = ['dist', 'build'].map((name) => path.join(root, name));
  try {
    fs.mkdirSync(dist);
    fs.mkdirSync(feeds);
    const at = (name) => path.join(dist, name);
    const payload = releaseFiles(VERSION).filter((name) => !/\.(sha256|minisig)$/.test(name));
    for (const name of payload) fs.writeFileSync(at(name), `bytes of ${name}`);
    for (const name of ['install.sh', 'install.ps1']) fs.copyFileSync(script(name), at(name));
    for (const name of releaseFiles(VERSION).filter((file) => file.endsWith('.sha256'))) {
      const file = name.slice(0, -7);
      const sum = crypto.createHash('sha256').update(fs.readFileSync(at(file))).digest('hex');
      fs.writeFileSync(at(name), `${sum}  ${file}\n`);
      fs.writeFileSync(at(`${file}.minisig`), minisign(release, fs.readFileSync(at(file)), `timestamp:1\tfile:${file}\thashed`));
    }
    const mac = (options) => fs.writeFileSync(path.join(feeds, 'appcast.xml'), appcast(fs.readFileSync(at(DMG)), options));
    const windows = (options) =>
      fs.writeFileSync(path.join(feeds, 'latest-windows.json'), JSON.stringify(windowsFeed(dist, options)));
    mac();
    windows();
    change({ at, feeds, mac, windows });
    const result = checkRelease({ dist, feeds, version: VERSION, ...keys });
    return Object.assign(result.problems, { sums: result.sums });
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
}

const finds = (pattern, change) => {
  const found = problems(change);
  assert.match(found.join('\n'), pattern);
};

test('a release has 23 files, and six of them are signatures', () => {
  assert.equal(releaseFiles(VERSION).length, 23);
  assert.equal(releaseFiles(VERSION).filter((name) => name.endsWith('.minisig')).length, 6);
});

test('a release without any signature is found', () => {
  const found = problems(({ at }) => {
    for (const name of releaseFiles(VERSION).filter((file) => file.endsWith('.minisig'))) fs.rmSync(at(name));
  });
  assert.equal(found.filter((problem) => problem.endsWith('.minisig is missing')).length, 6);
});

test('a good release has nothing wrong, and every file with both feeds is listed', () => {
  const found = problems();
  assert.deepEqual([...found], []);
  assert.equal(found.sums.length, 25);
  for (const line of found.sums) assert.match(line, /^[0-9a-f]{64} {2}(dist|build)\/\S+$/);
});

test('a missing file and one too much are found', () => {
  finds(/setup\.exe is missing/, ({ at }) => fs.rmSync(at(X64)));
  finds(/notes\.txt does not belong/, ({ at }) => fs.writeFileSync(at('notes.txt'), ''));
  finds(/latest-windows\.json is missing/, ({ feeds }) => fs.rmSync(path.join(feeds, 'latest-windows.json')));
  finds(/appcast\.xml is missing/, ({ feeds }) => fs.rmSync(path.join(feeds, 'appcast.xml')));
});

test('an install script that is missing or not the one in the repository is found', () => {
  finds(/install\.sh is missing/, ({ at }) => fs.rmSync(at('install.sh')));
  finds(/install\.sh is not the one in scripts/, ({ at }) => fs.appendFileSync(at('install.sh'), '\n'));
  finds(/install\.ps1 is not the one in scripts/, ({ at }) => fs.appendFileSync(at('install.ps1'), '\n'));
});

// A release's file comes without a charset, and Windows PowerShell then reads it as Latin-1.
test('install.ps1 is plain ASCII', () => {
  assert.ok(fs.readFileSync(script('install.ps1')).every((byte) => byte < 0x80));
});

test('a checksum of other bytes or another name is found', () => {
  finds(/zip\.sha256 is not the checksum/, ({ at }) => fs.appendFileSync(at(ZIP), 'x'));
  finds(/zip\.sha256 is not the checksum/, ({ at }) =>
    fs.writeFileSync(at(`${ZIP}.sha256`), fs.readFileSync(at(`${ZIP}.sha256`), 'utf8').replace(ZIP, X64)),
  );
});

test('an archive signature that is missing, of other bytes, by another key or for another file is found', () => {
  finds(/zip\.minisig is missing/, ({ at }) => fs.rmSync(at(`${ZIP}.minisig`)));
  finds(/zip\.minisig is not a signature/, ({ at }) => fs.appendFileSync(at(ZIP), 'x'));
  const by = (key, name) => ({ at }) =>
    fs.writeFileSync(at(`${ZIP}.minisig`), minisign(key, fs.readFileSync(at(ZIP)), `timestamp:1\tfile:${name}\thashed`));
  finds(/zip\.minisig is not a signature/, by(stranger, ZIP));
  finds(/zip\.minisig is not a signature/, by(release, X64));
});

test('a Mac feed that would not bring this DMG is found', () => {
  finds(/feed is not signed/, ({ mac }) => mac({ feedKey: stranger }));
  finds(/feed is not signed/, ({ feeds }) => {
    const file = path.join(feeds, 'appcast.xml');
    fs.writeFileSync(file, fs.readFileSync(file, 'utf8').replace('new<', 'old<'));
  });
  finds(/feed is not signed/, ({ feeds }) => fs.appendFileSync(path.join(feeds, 'appcast.xml'), '<item/>'));
  finds(/signature is not one of this DMG/, ({ mac }) => mac({ key: stranger }));
  finds(/signature is not one of this DMG/, ({ at }) => {
    const dmg = fs.readFileSync(at(DMG));
    dmg[0] ^= 1;
    fs.writeFileSync(at(DMG), dmg);
  });
  finds(/another length/, ({ at }) => fs.appendFileSync(at(DMG), 'x'));
  finds(/names 9\.8\.6, not 9\.8\.7/, ({ mac }) => mac({ version: '9.8.6' }));
  finds(/build 90806/, ({ mac }) => mac({ build: '90806' }));
  finds(/points at another file/, ({ mac }) => mac({ url: `https://example.com/${DMG}` }));
  finds(/2 items/, ({ mac }) => mac({ extra: '<item></item>' }));
});

test('a Windows feed that would not bring these installers is found', () => {
  finds(/names 9\.8\.6, not 9\.8\.7/, ({ windows }) => windows({ version: '9.8.6' }));
  finds(/does not name version/, ({ windows }) => windows({ signed: '9.8.6' }));
  finds(/signed by another key/, ({ windows }) => windows({ key: stranger }));
  finds(/points at another file/, ({ windows }) => windows({ base: 'https://example.com' }));
  finds(/does not verify/, ({ at }) => fs.appendFileSync(at(X64), 'x'));
  finds(/feed is for windows-aarch64/, ({ feeds }) => {
    const file = path.join(feeds, 'latest-windows.json');
    const feed = JSON.parse(fs.readFileSync(file, 'utf8'));
    delete feed.platforms['windows-x86_64'];
    fs.writeFileSync(file, JSON.stringify(feed));
  });
});
