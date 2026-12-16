#!/usr/bin/env node
// DBOT_RELEASE_DIR is for local tests: read the release tarball and checksum there without GitHub.
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { closeSync, createReadStream, createWriteStream, mkdirSync, mkdtempSync, openSync,
  readFileSync, rmSync, statSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { pipeline } from 'node:stream/promises';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('..', import.meta.url));
const { version } = JSON.parse(readFileSync(join(root, 'package.json'), 'utf8'));
const repo = 'DamChan0/dbot';
const api = `https://api.github.com/repos/${repo}/releases`;
const archiveName = `dbot-${version}-linux-x64.tar.gz`;
const tag = `v${version}`;
const installFlags = ['--yes', '--gui', '--no-gui', '--no-service', '--uninstall', '--purge'];
const usage = 'Usage: dbot-install [--yes] [--gui] [--no-service] [--from-source | --uninstall [--purge]]';

function run(command, args, stdio = 'inherit') {
  const child = spawnSync(command, args, { stdio });
  if (child.error) throw child.error;
  if (child.status !== 0) throw new Error(`${command} exited with ${child.signal ?? child.status}`);
}

async function publicRelease(directory, token) {
  const headers = { Accept: 'application/vnd.github+json', 'X-GitHub-Api-Version': '2022-11-28' };
  if (token) headers.Authorization = `Bearer ${token}`;
  const downloadBase = `https://github.com/${repo}/releases/download/${encodeURIComponent(tag)}`;
  const names = [`${archiveName}.sha256`, archiveName];
  let assets = [];
  try {
    const release = await fetch(`${api}/tags/${encodeURIComponent(tag)}`, {
      headers, redirect: 'error', signal: AbortSignal.timeout(10_000),
    });
    if (release.ok) ({ assets = [] } = await release.json());
  } catch {
    // API availability and quota are independent of the public release downloads.
  }
  for (const name of names) {
    const direct = `${downloadBase}/${name}`;
    const listed = Array.isArray(assets) && assets.find(asset => asset?.name === name);
    const url = listed?.browser_download_url === direct ? listed.browser_download_url : direct;
    const download = await fetch(url, { signal: AbortSignal.timeout(120_000) });
    if (!download.ok) throw new Error(`GitHub release asset ${name} returned HTTP ${download.status}`);
    await pipeline(download.body, createWriteStream(join(directory, name), { mode: 0o600 }));
  }
  return archiveName;
}

async function extract(directory, name, output, gui) {
  const archive = join(directory, name);
  const checksum = readFileSync(`${archive}.sha256`, 'utf8').trim();
  const match = /^([a-f\d]{64})[ \t]+\*?([^\r\n]+)$/i.exec(checksum);
  const hash = createHash('sha256');
  if (!match || match[2] !== name) throw new Error(`Invalid SHA-256 file for ${name}`);
  for await (const chunk of createReadStream(archive)) hash.update(chunk);
  if (hash.digest('hex') !== match[1].toLowerCase()) throw new Error(`SHA-256 mismatch for ${name}`);

  mkdirSync(join(output, 'bin'), { recursive: true, mode: 0o700 });
  const members = gui ? ['bin/dbot', 'bin/dbotd', 'bin/dbot-gui', 'dbot.png'] : ['bin/dbot', 'bin/dbotd'];
  for (const member of members) {
    // Write only named members to regular files we opened; archive paths and links never get extracted.
    const destination = join(output, member);
    const fd = openSync(destination, 'wx', member === 'dbot.png' ? 0o644 : 0o755);
    try {
      run('tar', ['-xOzf', archive, '--occurrence=1', '--', member], ['ignore', fd, 'inherit']);
    } finally {
      closeSync(fd);
    }
    if (statSync(destination).size === 0) throw new Error(`Empty release asset member: ${member}`);
  }
  console.log(`Verified SHA-256: ${name}`);
}

async function install(args) {
  if (args.length === 1 && ['-h', '--help'].includes(args[0])) {
    console.log(usage);
    return;
  }
  if (process.geteuid?.() === 0) {
    throw new Error('Run without sudo as your regular user. The AppImage and chmod +x need no sudo.');
  }
  const uninstall = args.includes('--uninstall');
  const source = args.includes('--from-source');
  if (args.some(flag => !installFlags.includes(flag) && flag !== '--from-source') ||
      (args.includes('--purge') && !uninstall) || (uninstall && source)) {
    throw new Error(usage);
  }
  const script = join(root, 'scripts', 'install.sh');
  const flags = args.filter(flag => flag !== '--from-source');
  // install.sh asks only on a terminal; anything else takes the defaults.
  if (!uninstall && !flags.includes('--yes') && !(process.stdin.isTTY && process.stdout.isTTY)) {
    flags.push('--yes');
  }
  if (uninstall || source || process.platform !== 'linux' || process.arch !== 'x64') {
    run('bash', [script, ...flags]);
    return;
  }

  const work = mkdtempSync(join(tmpdir(), 'dbot-install-'));
  const output = join(work, 'payload');
  try {
    try {
      const local = process.env.DBOT_RELEASE_DIR;
      const downloads = local ? resolve(local) : work;
      const token = process.env.GH_TOKEN || process.env.GITHUB_TOKEN;
      const name = local ? archiveName : await publicRelease(downloads, token);
      await extract(downloads, name, output, flags.includes('--gui'));
    } catch (error) {
      console.error(`Prebuilt Dbot unavailable (${error.message}); building from source.`);
      run('bash', [script, ...flags]);
      return;
    }
    run('bash', [script, ...flags, '--prebuilt', output]);
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
}

const args = process.argv.slice(2);
try {
  await install(args[0] === '--' ? args.slice(1) : args);
} catch (error) {
  console.error(`dbot-install: ${error.message}`);
  process.exitCode = 1;
}
