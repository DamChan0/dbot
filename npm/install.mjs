#!/usr/bin/env node
// DBOT_RELEASE_DIR is for local tests: read the release tarball and checksum there without GitHub.
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { closeSync, createReadStream, createWriteStream, mkdirSync, mkdtempSync, openSync,
  readFileSync, readdirSync, rmSync, statSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { pipeline } from 'node:stream/promises';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('..', import.meta.url));
const { version } = JSON.parse(readFileSync(join(root, 'package.json'), 'utf8'));
const repo = 'DamChan0/dbot';
const api = `https://api.github.com/repos/${repo}/releases`;
const archiveName = `dbot-${version}-linux-x64.tar.gz`;
const assetPattern = /^dbot-[0-9][\w.+-]*-linux-x64\.tar\.gz$/;
const installFlags = ['--no-gui', '--no-service', '--uninstall', '--purge'];
const usage = 'Usage: dbot-install [--no-gui] [--no-service] [--from-source | --uninstall [--purge]]';

function run(command, args, stdio = 'inherit') {
  const child = spawnSync(command, args, { stdio });
  if (child.error) throw child.error;
  if (child.status !== 0) throw new Error(`${command} exited with ${child.signal ?? child.status}`);
}

function ghRelease(directory) {
  const env = { ...process.env, GH_PROMPT_DISABLED: '1' };
  if (spawnSync('gh', ['auth', 'status', '--hostname', 'github.com'], { env, stdio: 'ignore' }).status !== 0) {
    return undefined;
  }
  for (const [ref, name] of [[[`v${version}`], archiveName], [[], 'dbot-*-linux-x64.tar.gz']]) {
    const result = spawnSync('gh', ['release', 'download', ...ref, '-R', repo, '-D', directory,
      '--pattern', name, '--pattern', `${name}.sha256`, '--clobber'], { env, stdio: 'ignore' });
    if (result.status !== 0) continue;
    const names = readdirSync(directory);
    const choices = names.filter(file => assetPattern.test(file) && names.includes(`${file}.sha256`));
    if (choices.length === 1) return choices[0];
  }
}

async function github(url, token, accept) {
  return fetch(url, {
    headers: { Authorization: `Bearer ${token}`, Accept: accept, 'X-GitHub-Api-Version': '2022-11-28' },
    signal: AbortSignal.timeout(120_000),
  });
}

async function apiRelease(directory, token) {
  for (const [ref, exactName] of [[`tags/v${version}`, archiveName], ['latest', undefined]]) {
    const response = await github(`${api}/${ref}`, token, 'application/vnd.github+json');
    if (response.status === 404) continue;
    if (!response.ok) throw new Error(`GitHub release metadata returned HTTP ${response.status}`);
    const { assets } = await response.json();
    const archive = assets.find(({ name }) => exactName ? name === exactName : assetPattern.test(name));
    const checksum = archive && assets.find(({ name }) => name === `${archive.name}.sha256`);
    if (!checksum) continue;
    for (const asset of [checksum, archive]) {
      if (!Number.isSafeInteger(asset.id) || asset.id < 1) throw new Error('Invalid GitHub asset ID');
      const download = await github(`${api}/assets/${asset.id}`, token, 'application/octet-stream');
      if (!download.ok) throw new Error(`GitHub release download returned HTTP ${download.status}`);
      await pipeline(download.body, createWriteStream(join(directory, asset.name), { mode: 0o600 }));
    }
    return archive.name;
  }
  throw new Error('No Linux x64 tarball and checksum on the matching or latest GitHub release');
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
      const name = local ? archiveName : ghRelease(downloads) || (token && await apiRelease(downloads, token));
      if (!name) throw new Error('Cannot download the release; sign in with gh or set GH_TOKEN');
      await extract(downloads, name, output, !flags.includes('--no-gui'));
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
