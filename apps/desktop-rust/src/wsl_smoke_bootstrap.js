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
