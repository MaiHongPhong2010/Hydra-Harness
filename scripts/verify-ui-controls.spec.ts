/** Control classification rejects missing roles and inappropriate exemptions. */
import { describe, expect, it } from 'vitest'
import { findUiControlViolations } from './verify-ui-controls.ts'

describe('native UI control policy', () => {
  it.each(['<button>+</button>', '<Button>{"×"}</Button>', '<summary>▸</summary>', '<span role="button">🔈</span>'])('rejects a literal action icon in %s', (example) => {
    expect(findUiControlViolations(example, 'controls.tsx')).toEqual([expect.stringContaining('text icon')])
  })

  it('keeps data, shortcut notation, named buttons and vector geometry', () => {
    expect(findUiControlViolations(`<>
      <code>+</code><kbd>Ctrl + X</kbd><button>{name}</button><button>Copy</button>
      <button aria-label="Add"><svg><path d="M2 4h4" /></svg></button>
    </>`, 'controls.tsx')).toEqual([])
  })

  it('rejects embedded images in icon artwork while allowing content images', () => {
    const source = '<svg><image href={src} /></svg>'
    expect(findUiControlViolations(source, 'ui-primitives/src/HydraLogo.tsx')).toEqual([expect.stringContaining('vector geometry')])
    expect(findUiControlViolations(source, 'ui-primitives/src/icons/add.tsx')).toHaveLength(1)
    expect(findUiControlViolations(source, 'attachments.tsx')).toEqual([])
  })

  it('accepts standard controls, owned editor interiors, and non-field inputs', () => {
    expect(findUiControlViolations(`const view = <>
      <input data-hydra-control="field" type={secret ? 'password' : 'text'} />
      <select data-hydra-control={'compact'}><option>One</option></select>
      <textarea data-hydra-control="field" />
      <input data-hydra-control="embedded" />
      <textarea data-hydra-control="editor" />
      <button aria-haspopup="menu" data-hydra-control="action" />
      <button aria-haspopup="listbox" data-hydra-control="compact" />
      <button aria-haspopup="dialog" />
      <input type="checkbox" /><input type="file" /><input type="hidden" />
    </>`, 'controls.tsx')).toEqual([])
  })

  it.each([
    '<input />', '<select />', '<textarea />', '<input type={kind} />',
    '<button aria-haspopup="menu" />', '<button aria-haspopup="listbox" />', '<button aria-haspopup="tree" />',
    '<input data-hydra-control="editor" />', '<select data-hydra-control="embedded" />',
    '<textarea data-hydra-control="action" />', '<input data-hydra-control={variant} />',
    '<input data-hydra-control="custom" />',
  ])('rejects %s', (source) => {
    expect(findUiControlViolations(`const view = ${source}`, 'controls.tsx')).toEqual([
      expect.stringMatching(/^controls\.tsx:1: .*requires data-hydra-control/),
    ])
  })
})
