// @vitest-environment jsdom
import { afterEach, expect, it, vi } from 'vitest'
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { NativeBrowserDialog } from '../src/client/NativeBrowserDialog.tsx'

afterEach(cleanup)

it('shows Agent dialogs as read-only until takeover', () => {
  const respond = vi.fn(async () => {})
  render(<NativeBrowserDialog dialog={{ id:'one',document:3,kind:'confirm',message:'Send?' }} disabled respond={respond} />)
  expect(screen.getByText('confirm: Send?')).toBeTruthy()
  expect(screen.queryByRole('button')).toBeNull()
  expect(respond).not.toHaveBeenCalled()
})

it('keeps a prompt draft after a rejected stale response and acknowledges a retry', async () => {
  const respond = vi.fn<(accept:boolean,text?:string)=>Promise<void>>()
    .mockRejectedValueOnce(new Error('The dialog has closed')).mockResolvedValueOnce()
  render(<NativeBrowserDialog dialog={{ id:'one',document:3,kind:'prompt',message:'Name?',defaultText:'Default name' }} disabled={false} respond={respond} />)
  expect(screen.getByRole<HTMLInputElement>('textbox').value).toBe('Default name')
  fireEvent.change(screen.getByRole('textbox'),{ target:{ value:'Fixture response' } })
  fireEvent.click(screen.getByRole('button',{ name:'Accept' }))
  await waitFor(() => { expect(screen.getByRole('alert').textContent).toContain('dialog has closed') })
  expect(screen.getByRole<HTMLInputElement>('textbox').value).toBe('Fixture response')
  fireEvent.click(screen.getByRole('button',{ name:'Accept' }))
  await waitFor(() => { expect(respond).toHaveBeenCalledTimes(2) })
  expect(respond).toHaveBeenLastCalledWith(true,'Fixture response')
})

it('dismisses without sending a prompt draft and prevents concurrent answers', async () => {
  let complete: () => void = () => {}
  const respond = vi.fn(() => new Promise<void>((resolve) => {complete=resolve}))
  render(<NativeBrowserDialog dialog={{ id:'one',document:3,kind:'prompt',message:'Name?' }} disabled={false} respond={respond} />)
  fireEvent.change(screen.getByRole('textbox'),{ target:{ value:'Discarded response' } })
  fireEvent.click(screen.getByRole('button',{ name:'Dismiss' }))
  fireEvent.click(screen.getByRole('button',{ name:'Accept' }))
  expect(respond).toHaveBeenCalledExactlyOnceWith(false,undefined)
  expect(screen.getByRole<HTMLButtonElement>('button',{ name:'Accept' }).disabled).toBe(true)
  complete()
  await waitFor(() => { expect(screen.getByRole<HTMLButtonElement>('button',{ name:'Accept' }).disabled).toBe(false) })
})
