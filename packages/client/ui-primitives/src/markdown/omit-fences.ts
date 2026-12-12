/** Source-preserving fence omission for plain-text disclosures using the shared Markdown grammar. */
import { parseGfm } from './parse.ts'

interface FenceNode {
  readonly type: string
  readonly lang?: string | null | undefined
  readonly position?: {
    readonly start: { readonly offset?: number | undefined }
    readonly end: { readonly offset?: number | undefined }
  } | undefined
  readonly children?: readonly FenceNode[] | undefined
}

/**
 * Remove exact composed-feature fences while preserving all other source text.
 * @param text - complete or streaming Markdown source.
 * @param languages - exact fence languages whose content has another presentation.
 * @returns the source without those fenced blocks; unrelated code and inline text remain literal.
 */
export function omitMarkdownFences(text: string, languages: readonly string[]): string {
  const ranges: { start: number; end: number }[] = []
  const visit = (node: FenceNode): void => {
    if (node.type === 'code' && node.lang !== undefined && node.lang !== null && languages.includes(node.lang)) {
      const start = node.position?.start.offset
      const end = node.position?.end.offset
      if (start !== undefined && end !== undefined) ranges.push({ start, end })
      return
    }
    for (const child of node.children ?? []) visit(child)
  }
  visit(parseGfm(text))
  let cursor = 0
  let visible = ''
  for (const range of ranges) {
    visible += text.slice(cursor, range.start)
    cursor = range.end
  }
  return visible + text.slice(cursor)
}
