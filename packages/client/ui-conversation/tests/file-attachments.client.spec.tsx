// @vitest-environment jsdom
import { afterEach, expect, it } from 'vitest'
import { cleanup, render } from '@testing-library/react'
import { PendingSteeringBubble } from '../src/client/chat/MessageItem.tsx'
import { en } from '../src/client/locales.ts'

afterEach(cleanup)

it('renders durable ordinary files as named chips and tolerates malformed history blocks', () => {
  const t = ((key: keyof typeof en, params?: Record<string, unknown>) => {
    const value = en[key] ?? key
    return value.replace(/\{(\w+)\}/g, (_, name: string) => {
      const replacement = params?.[name]
      return typeof replacement === 'string' || typeof replacement === 'number' ? String(replacement) : ''
    })
  }) as Parameters<typeof PendingSteeringBubble>[0]['t']
  const view = render(<PendingSteeringBubble t={t} renderMessageImages={() => null}
    content={[{ type: 'file', attachment: { attachmentId: 'sha256:file', name: 'notes.txt', bytes: 5 } },
      null, { type: 'file', attachment: null }, { type: 'file', attachment: { name: 'bad', bytes: 'wrong' } }]} />)
  const group = view.getByRole('group', { name: 'Attached files' })
  expect(group.textContent).toContain('notes.txt')
  expect(group.textContent).toContain('5 bytes')
  expect(view.getByTitle('notes.txt').textContent).toBe('notes.txt')
})
