type ImportedCounts = { history: number; sites: number; bookmarks: number; downloads: number }

/** Copy compatible history, site rules and bookmarks into the CEF profile.
 * @param sourceDirectory - absolute Electron profile directory.
 * @param destinationDirectory - distinct absolute CEF profile directory.
 * @param options - disabled merge option for a fresh-profile import.
 * @returns imported counts, or undefined if the destination has already been initialized.
 */
export function importProfile(sourceDirectory: string, destinationDirectory: string, options?: { mergeExisting?: false }): Promise<ImportedCounts | undefined>

/** Copy or stage compatible Electron data based on the merge option.
 * @param sourceDirectory - absolute Electron profile directory.
 * @param destinationDirectory - distinct absolute CEF profile directory.
 * @param options - choose whether the next CEF startup applies a staged merge.
 * @returns imported counts, a pending receipt, or undefined when no import was needed.
 */
export function importProfile(sourceDirectory: string, destinationDirectory: string, options: { mergeExisting?: boolean }): Promise<ImportedCounts | { pending: true } | undefined>
