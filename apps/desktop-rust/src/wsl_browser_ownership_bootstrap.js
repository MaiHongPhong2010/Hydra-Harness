// Fixture-only profile and provider overrides run between the production WSL and Host bootstraps.
import { mkdirSync as mkdirOwnership, rmSync as removeOwnership } from 'node:fs';

const [ownershipProfile, ownershipFixture] = process.argv.splice(2, 2);
if (!/^\/tmp\/hydra-wsl-browser-ownership-[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/.test(ownershipProfile)) {
  throw new Error('Invalid disposable WSL Browser ownership profile');
}
const ownershipSite = new URL(ownershipFixture);
if (ownershipSite.protocol !== 'http:' || ownershipSite.hostname !== '127.0.0.1' || !ownershipSite.port || ownershipSite.port === '0'
    || ownershipSite.pathname !== '/' || ownershipSite.search || ownershipSite.hash
    || ownershipSite.username || ownershipSite.password) {
  throw new Error('WSL Browser ownership requires a separate IPv4 loopback fixture root');
}
if (process.env.HYDRA_DESKTOP_BROWSER_BRIDGE !== 'stdio' || !/^[0-9a-f]{64}$/.test(process.env.HYDRA_DESKTOP_BRIDGE_TOKEN ?? '')) {
  throw new Error('The authenticated WSL Browser pipe is unavailable');
}
mkdirOwnership(ownershipProfile, { mode: 0o700 });
process.once('exit', () => {
  process.chdir(home);
  removeOwnership(ownershipProfile, { recursive: true, force: true });
});
process.chdir(ownershipProfile);
process.env.HOME = ownershipProfile;
process.env.HYDRA_HOME = ownershipProfile;
process.env.HYDRA_AGENTS_HOME = join(ownershipProfile, '.agents');
process.env.TMPDIR = ownershipProfile;
process.env.HYDRA_TELEMETRY_DISABLED = '1';
process.env.DEEPSEEK_API_KEY = 'hydra-local-fixture';
process.env.DEEPSEEK_BASE_URL = ownershipSite.origin;
