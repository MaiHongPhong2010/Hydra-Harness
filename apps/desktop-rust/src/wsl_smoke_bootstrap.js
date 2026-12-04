import { mkdirSync, rmSync, writeFileSync } from 'node:fs';

const [profile, workspaceName] = process.argv.splice(2, 2);
mkdirSync(profile, { mode: 0o700 });
process.once('exit', () => {
  process.chdir(home);
  rmSync(profile, { recursive: true, force: true });
});
const workspace = join(profile, workspaceName);
mkdirSync(workspace);
writeFileSync(join(workspace, 'sample.txt'), 'Hydra WSL workspace\n');
process.chdir(profile);
process.env.HYDRA_HOME = profile;
process.env.HYDRA_TELEMETRY_DISABLED = '1';

if (process.env.HYDRA_DESKTOP_BROWSER_BRIDGE === 'stdio') {
  const bridgeEntry = createRequire(entry).resolve('@hydraharness/harness-native-command/desktop-bridge');
  const { desktopPort } = await import(entryUrl(bridgeEntry).href);
  const pipe = desktopPort('browser');
  if (!pipe) throw new Error('The WSL Browser pipe is unavailable');
  const receive = (message) => {
    if (message?.type !== 'hydra-wsl-smoke-ping' || message.instance !== instance) return;
    pipe.off('message', receive);
    pipe.postMessage({ type: 'hydra-wsl-smoke-pong', instance });
  };
  pipe.on('message', receive);
}
