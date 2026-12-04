/** Imports one snapshot of compatible Electron profile data into the private CEF profile. */

import { readFile, realpath, stat } from 'node:fs/promises'
import { basename, dirname, isAbsolute, join, relative, resolve, sep } from 'node:path'
import { fileURLToPath } from 'node:url'
import { importElectronProfile } from '../../../apps/desktop/native-profile-import.cjs'

async function canonicalDestination(path) {
  try { return await realpath(path) }
  catch (error) {
    if (error.code !== 'ENOENT' || dirname(path) === path) throw error
    return join(await canonicalDestination(dirname(path)), basename(path))
  }
}

/** Copy app-owned Browser history, site rules, and bookmarks into their respective CEF files once.
 * @param sourceDirectory - an explicit Electron profile selected by the user.
 * @param destinationDirectory - a distinct CEF profile directory.
 * @param options - set mergeExisting to stage a merge for the next CEF Host startup.
 * @returns imported counts, a pending receipt, or undefined when there is no new import.
 */
export async function importProfile(sourceDirectory, destinationDirectory, options = {}) {
  if (!isAbsolute(sourceDirectory) || !isAbsolute(destinationDirectory)) {
    throw new Error('Use distinct absolute Electron and CEF profile directories')
  }
  const [sourcePath, target] = await Promise.all([realpath(sourceDirectory), canonicalDestination(resolve(destinationDirectory))])
  const withinSource = relative(sourcePath, target)
  if (!isAbsolute(withinSource) && withinSource !== '..' && !withinSource.startsWith(`..${sep}`)) {
    throw new Error('Use a CEF profile outside the Electron profile directory')
  }
  const incoming = join(sourcePath, 'browser-management.json')
  if ((await stat(incoming)).size > 16 * 1024 * 1024) throw new Error('Electron Browser profile exceeds the import size limit')
  const source = JSON.parse(await readFile(incoming, 'utf8'))
  if (source?.version !== 1) throw new Error('Unsupported Electron browser profile format')
  return await importElectronProfile(target, source, options.mergeExisting === true)
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const args = process.argv.slice(2)
  const mergeExisting = args.at(-1) === '--merge-existing'
  if (mergeExisting) args.pop()
  const [source, target, ...extra] = args
  if (!source || extra.length > 0) throw new Error('Usage: import-profile.mjs <absolute Electron profile> [absolute CEF profile] [--merge-existing]')
  const root = fileURLToPath(new URL('../../../', import.meta.url))
  const destination = target ?? join(root, '.hydra-build', 'cef-lab', 'hydra-home', 'desktop-cef-lab', 'native')
  console.log(JSON.stringify(await importProfile(source, destination, { mergeExisting }) ?? { imported: false }))
}
