/** Imports one snapshot of compatible Electron profile data into the private CEF profile. */

import { join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { importProfile, runProfileImport } from '../../../apps/desktop/native-profile-import.cjs'

export { importProfile }

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const root = fileURLToPath(new URL('../../../', import.meta.url))
  await runProfileImport(process.argv.slice(2), join(root, '.hydra-build', 'cef-lab', 'hydra-home', 'desktop-cef-lab', 'native'))
}
