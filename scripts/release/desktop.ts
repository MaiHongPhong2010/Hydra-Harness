/** Platform packages are generated from the native builds of the same release tag. */

import { join } from 'node:path'
import { isDeepStrictEqual } from 'node:util'
import { validateTarballPayload } from '../publication-payload.ts'
import { tarballName } from './families.ts'
import { capture } from './process.ts'
import { tarballFiles, type PackedIdentity } from './tarball.ts'

/**
 * Describe the prebuilt packages for the supported Desktop matrix.
 * @param version - Exact CLI version, including the prerelease suffix.
 * @returns npm manifests with platform filters and the native installation files.
 */
export function desktopManifests(version: string) {
  return ['darwin', 'linux', 'win32'].flatMap(os => ['x64', 'arm64'].map((cpu) => {
    const suffix = os === 'win32' ? '.exe' : ''
    return {
      name: `@hydraharness/harness-desktop-${os}-${cpu}`,
      version,
      license: 'MIT',
      repository: 'github:MaiHongPhong2010/Hydra-Harness',
      publishConfig: { access: 'public' },
      os: [os],
      cpu: [cpu],
      ...(os === 'linux' ? { libc: ['glibc'] } : {}),
      files: [`hydra-desktop${suffix}`, `hydra-harness${suffix}`, 'hydra-native.json', 'licenses', 'web-dist'],
    }
  }))
}

/**
 * Check a platform archive before upload and after artifact transfer.
 * @param directory - Directory containing the npm tarball.
 * @param manifest - Expected platform and release metadata.
 * @returns Verified tarball filename.
 */
export function desktopTarball(directory: string, manifest: ReturnType<typeof desktopManifests>[number]): string {
  const filename = tarballName(manifest)
  const tarball = join(directory, filename)
  const packed: unknown = JSON.parse(capture('tar', ['-xOzf', tarball, 'package/package.json']))
  if (!isDeepStrictEqual(packed, manifest)) throw new Error(`Unexpected Desktop manifest in ${filename}`)
  const files = tarballFiles(tarball)
  validateTarballPayload(files, manifest.name)
  const required = manifest.files.filter(file => file !== 'web-dist' && file !== 'licenses')
  for (const file of [...required, 'web-dist/index.html', 'licenses/native-web-formatter.txt',
    'licenses/native-image-codecs.txt', 'licenses/native-web-auth.txt']) {
    if (!files.includes(`package/${file}`)) throw new Error(`${filename} lacks ${file}`)
  }
  return filename
}

/**
 * Validate the full set before adding it to the CLI's publish order.
 * @param directory - Directory of tarballs from the native build jobs.
 * @param version - CLI version being packed.
 * @returns Verified filenames in stable order.
 */
export function desktopTarballs(directory: string, version: string): string[] {
  return desktopManifests(version).map(manifest => desktopTarball(directory, manifest))
}

/**
 * Require a complete, version-matched Desktop set before the first registry write.
 * @param directory - Packed release directory.
 * @param cli - CLI entry for the release tag.
 * @param order - Tarball filenames in publication order.
 */
export function verifyDesktopRelease(directory: string, cli: PackedIdentity, order: readonly string[]): void {
  const filename = tarballName(cli)
  const index = order.indexOf(filename)
  const native = desktopTarballs(directory, cli.version)
  if (index < 0 || native.some(file => !order.slice(0, index).includes(file))) {
    throw new Error('All platform packages must publish before the Hydra CLI')
  }
  const packed = JSON.parse(capture('tar', ['-xOzf', join(directory, filename), 'package/package.json'])) as {
    optionalDependencies?: Record<string, string>
  }
  for (const { name } of desktopManifests(cli.version)) {
    if (packed.optionalDependencies?.[name] !== cli.version) throw new Error(`CLI must pin ${name}@${cli.version}`)
  }
}
