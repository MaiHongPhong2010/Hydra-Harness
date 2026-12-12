/** Explicit Markdown blockquotes and their adjacent display separators. */

/** One blockquote span in original UTF-16 text, excluding its trailing line break. */
export interface MessageQuoteRange {
  readonly start: number
  readonly end: number
}

/**
 * Remove one explicit quote marker per line without interpreting its contents.
 * @param text - consecutive quoted lines with up to three leading spaces.
 * @returns literal excerpt with normalized line endings.
 */
export function quoteTextOf(text: string): string {
  return text.replace(/\r\n?/gu, '\n').replace(/^ {0,3}>[ \t]?/gmu, '')
}

/**
 * Recognize consecutive explicitly marked, nonblank blockquote lines.
 * @param text - complete original user message.
 * @returns ordered quote spans; inline greater-than signs stay ordinary text.
 */
export function messageQuoteRanges(text: string): readonly MessageQuoteRange[] {
  const ranges: MessageQuoteRange[] = []
  for (const match of text.matchAll(/^ {0,3}>[^\r\n]*(?:\r?\n {0,3}>[^\r\n]*)*/gmu)) {
    if (quoteTextOf(match[0]).trim() !== '') ranges.push({ start: match.index, end: match.index + match[0].length })
  }
  return ranges
}

/** Atomic quote or newline display replacement, retaining its original text span. */
export type QuotePresentationRange = MessageQuoteRange & (
  { readonly kind: 'quote'; readonly text: string } | { readonly kind: 'separator'; readonly text: string }
)

/**
 * Project quote excerpts and neighboring blank lines without rewriting message text.
 * @param text - complete original user message.
 * @returns quote nodes and replacements: two adjacent newlines become a space, further newlines remain line breaks.
 */
export function quotePresentationRanges(text: string): readonly QuotePresentationRange[] {
  const ranges: QuotePresentationRange[] = []
  const separator = (start: number, end: number): void => {
    if (end - start >= 2) ranges.push({ start, end, kind: 'separator', text: '\n'.repeat(end - start - 2) || ' ' })
  }
  for (const range of messageQuoteRanges(text)) {
    let before = range.start
    while (text[before - 1] === '\n') before--
    separator(before, range.start)
    ranges.push({ ...range, kind: 'quote', text: quoteTextOf(text.slice(range.start, range.end)) })
    let after = range.end
    while (text[after] === '\n') after++
    separator(range.end, after)
  }
  return ranges
}
