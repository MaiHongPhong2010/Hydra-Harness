/** Plain Markdown quote insertion for the existing textarea composer. */

/**
 * Prefix each selected line exactly as DeepSeek's quote formatter does.
 * @param text - visible transcript text.
 * @returns Markdown blockquote lines with normalized line endings.
 */
export function formatQuoteText(text: string): string {
  return text.replace(/\r\n?/gu, '\n').split('\n').map(line => `> ${line}`).join('\n')
}

/**
 * Insert a separated quote at a retained caret without replacing draft text.
 * @param draft - complete current draft.
 * @param text - selected visible transcript text.
 * @param at - original composer selection end in UTF-16 coordinates.
 * @returns the next draft and its first unquoted caret, or undefined for an empty selection or stale position.
 */
export function insertQuoteDraft(draft: string, text: string, at: number): { draft: string; caret: number } | undefined {
  if (text.trim() === '' || !Number.isInteger(at) || at < 0 || at > draft.length) return undefined
  const before = draft.slice(0, at)
  const after = draft.slice(at)
  const prefix = before === '' || before.endsWith('\n\n') ? '' : before.endsWith('\n') ? '\n' : '\n\n'
  const suffix = after.startsWith('\n\n') ? '' : after.startsWith('\n') ? '\n' : '\n\n'
  const quote = formatQuoteText(text)
  return { draft: before + prefix + quote + suffix + after, caret: before.length + prefix.length + quote.length + 2 }
}
