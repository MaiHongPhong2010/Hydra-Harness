import { existsSync, realpathSync } from 'node:fs';
import { createRequire } from 'node:module';
import { homedir } from 'node:os';
import { dirname, isAbsolute, join } from 'node:path';
import { pathToFileURL as entryUrl } from 'node:url';

const [major, minor] = process.versions.node.split('.').map(Number);
if (!(major >= 24 || (major === 22 && minor >= 19))) {
  throw new Error('This WSL distro needs Node.js 22.19+ in the 22.x line or Node.js 24 and newer');
}

const entry = realpathSync(process.argv[1]);
if (!existsSync(join(dirname(entry), '../config/desktop-format.mjs'))) {
  throw new Error('Install the Rust Desktop-compatible Hydra CLI in this WSL distro');
}
const webModule = await import(entryUrl(createRequire(entry).resolve('@hydraharness/harness-web-app')).href);
if (webModule.DESKTOP_LOOPBACK_PROTOCOL !== 2) {
  throw new Error('Install the matching Rust Desktop Hydra CLI in this WSL distro');
}
process.argv[1] = entry;
const [instance] = process.argv.splice(2, 1);
if (!/^[0-9a-f]{32}$/.test(instance)) throw new Error('Invalid Rust Desktop launch identifier');

const home = homedir();
if (!isAbsolute(home)) throw new Error('The WSL user needs an absolute home directory');
process.chdir(home);
process.env.HYDRA_HOME = join(home, '.hydra', 'desktop-host');
process.env.HYDRA_RUST_DESKTOP_HOST = '1';
process.env.HYDRA_RUST_DESKTOP_WSL = '1';
process.env.HYDRA_RUST_DESKTOP_INSTANCE = instance;
delete process.env.HYDRA_DESKTOP_BROWSER_BRIDGE;
delete process.env.HYDRA_DESKTOP_BRIDGE_TOKEN;
delete process.env.ELECTRON_RUN_AS_NODE;
if (process.argv[2] === '--hydra-browser-pipe') {
  const [, token] = process.argv.splice(2, 2);
  if (!/^[0-9a-f]{64}$/.test(token)) throw new Error('Invalid Rust Desktop Browser connection');
  process.env.HYDRA_DESKTOP_BROWSER_BRIDGE = 'stdio';
  process.env.HYDRA_DESKTOP_BRIDGE_TOKEN = token;
}
