// @vitest-environment jsdom

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { cleanup, fireEvent, render } from '@testing-library/react'
import type {
  BrowserAnnotationAttachment, ComposerAttachment, ComposerAttachmentsOwnerProps, ComposerAttachmentsProps,
} from '@hydraharness/harness-client-ui-conversation/client'
import { ComposerAttachments } from '../src/client/ComposerAttachments.tsx'

beforeEach(() => {
  vi.stubGlobal('ResizeObserver', class {
    observe(): void {}
    unobserve(): void {}
    disconnect(): void {}
  })
})

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

const t = ((key: string, params?: Readonly<Record<string, unknown>>): string => {
  const messages: Record<string, string> = {
    'image.pending': 'Pending images',
    'image.original': 'Original image',
    'image.preview': 'Original image preview',
    'image.closePreview': 'Close original image preview',
    'image.download': 'Download image',
    'browserAnnotation.pending': 'Pending browser annotations',
    'browserAnnotation.comment': 'Add a comment…',
    'image.openOriginal': 'View original',
    'image.scrollLeft': 'Scroll images left',
    'image.scrollRight': 'Scroll images right',
    'image.dropBlocked': 'Images cannot be added right now',
    'image.dropTitle': 'Drag images here to add them',
  }
  if (key === 'image.remove') {
    const name = params?.name
    return `Remove image ${typeof name === 'string' ? name : ''}`
  }
  if (key === 'image.dropDesc') {
    const count = params?.count
    const size = params?.size
    return `Up to ${typeof count === 'number' ? String(count) : ''} images, ${typeof size === 'string' ? size : ''} each`
  }
  if (key === 'browserAnnotation.remove') {
    const name = params?.name
    return `Remove browser annotation ${typeof name === 'string' ? name : ''}`
  }
  if (key === 'file.remove' || key === 'file.retry' || key === 'file.uploading' || key === 'image.retry') return `${key}: ${String(params?.name)}`
  if (key === 'file.size') return `${String(params?.bytes)} bytes`
  return messages[key] ?? key
}) as ComposerAttachmentsProps['t']

function attachment(id: string, name = `${id}.png`): ComposerAttachment {
  return {
    kind: 'image',
    id: id as ComposerAttachment['id'],
    file: new File([Uint8Array.of(1)], name, { type: 'image/png' }),
    previewUrl: `blob:${id}`,
  }
}

function props(overrides: Partial<ComposerAttachmentsOwnerProps> = {}): ComposerAttachmentsProps {
  return {
    attachments: [],
    canAcceptDrop: true,
    onAddImages: () => {},
    onRemoveImage: () => {},
    t,
    ...overrides,
  } as unknown as ComposerAttachmentsProps
}

function annotation(id: string, name = 'browser-annotation.html.txt', comment = ''): BrowserAnnotationAttachment {
  return {
    kind: 'browser-annotation',
    id: id as BrowserAnnotationAttachment['id'],
    file: new File(['<button>Continue</button>'], name, { type: 'text/plain' }),
    comment,
  }
}

describe('ComposerAttachments', () => {
  it('renders queued files, inferred upload sizes and ready states without unsupported actions', () => {
    const image = attachment('image')
    const file = { kind: 'file' as const, id: 'notes' as ComposerAttachment['id'], file: new File(['hello'], 'notes.txt') }
    const view = render(<ComposerAttachments {...props({ attachments: [image], files: [file],
      imageUploads: { [image.id]: { status: 'uploading', loaded: 0 } } })} />)
    expect(view.getByRole('progressbar', { name: 'file.uploading: notes.txt' })).toHaveProperty('value', 0)
    expect(view.getByRole('progressbar', { name: 'file.uploading: notes.txt' })).toHaveProperty('max', 5)
    expect(view.getByRole('progressbar', { name: 'image.uploading' })).toHaveProperty('max', image.file.size)
    expect(view.getByRole('button', { name: 'file.remove: notes.txt' })).toHaveProperty('disabled', true)
    view.rerender(<ComposerAttachments {...props({ attachments: [image], files: [file],
      imageUploads: { [image.id]: { status: 'ready', receiptId: 'image-receipt',
        image: { attachmentId: 'sha256:image' as never, mediaType: 'image/png', bytes: 1, width: 1, height: 1 } } },
      fileUploads: { notes: { status: 'uploading', loaded: 1 } } })} />)
    expect(view.getByText('image.ready')).toBeTruthy()
    expect(view.getByRole('progressbar', { name: 'file.uploading: notes.txt' })).toHaveProperty('max', 5)
    view.rerender(<ComposerAttachments {...props({ files: [file], fileUploads: { notes: { status: 'ready', receiptId: 'file-receipt',
      file: { attachmentId: 'sha256:file' as never, name: 'notes.txt', bytes: 5 } } } })} />)
    expect(view.getByText('file.ready')).toBeTruthy()
    view.rerender(<ComposerAttachments {...props({ files: [file], fileUploads: { notes: { status: 'error', message: 'Retry later' } } })} />)
    expect(view.getByRole('button', { name: 'file.retry: notes.txt' })).toHaveProperty('disabled', true)
  })

  it('announces a document drop destination when ordinary files are accepted', () => {
    const view = render(<ComposerAttachments {...props({ canAcceptFiles: true })} />)
    fireEvent.dragEnter(document.body, { dataTransfer: { types: ['Files'], files: [], items: [] } })
    expect(view.getByRole('status').textContent).toContain('file.dropTitle')
    expect(view.getByRole('status').textContent).toContain('file.dropDesc')
  })
  it('adds image upload progress and retry without replacing preview or removal', () => {
    const image = attachment('staged-image')
    const onRetryImageUpload = vi.fn()
    const onRemoveImage = vi.fn()
    const view = render(<ComposerAttachments {...props({ attachments: [image], onRetryImageUpload, onRemoveImage,
      imageUploads: { [image.id]: { status: 'uploading', loaded: 1, total: 4 } } })} />)
    expect(view.getByRole('img', { name: image.file.name })).toBeTruthy()
    expect(view.getByRole('progressbar', { name: 'image.uploading' })).toHaveProperty('value', 1)
    view.rerender(<ComposerAttachments {...props({ attachments: [image], onRetryImageUpload, onRemoveImage,
      imageUploads: { [image.id]: { status: 'error', message: 'Image upload interrupted' } } })} />)
    expect(view.getByRole('alert', { name: 'Image upload interrupted' })).toBeTruthy()
    fireEvent.click(view.getByRole('button', { name: `image.retry: ${image.file.name}` }))
    expect(onRetryImageUpload).toHaveBeenCalledWith(image.id)
    fireEvent.click(view.getByRole('button', { name: `Remove image ${image.file.name}` }))
    expect(onRemoveImage).toHaveBeenCalledWith(image.id)
  })
  it('shows upload progress, retained errors, retry and remove for ordinary files', () => {
    const file = { kind: 'file' as const, id: 'file' as ComposerAttachment['id'], file: new File(['hello'], 'notes.txt') }
    const onRemoveFile = vi.fn()
    const onRetryFileUpload = vi.fn()
    const view = render(<ComposerAttachments {...props({ files: [file], onRemoveFile, onRetryFileUpload,
      fileUploads: { file: { status: 'uploading', loaded: 2, total: 5 } } })} />)
    expect(view.getByTitle('notes.txt')).toBeTruthy()
    expect(view.getByText('5 bytes')).toBeTruthy()
    expect(view.getByRole('progressbar', { name: 'file.uploading: notes.txt' })).toHaveProperty('value', 2)
    view.rerender(<ComposerAttachments {...props({ files: [file], onRemoveFile, onRetryFileUpload,
      fileUploads: { file: { status: 'error', message: 'Upload interrupted' } } })} />)
    expect(view.getByRole('alert').textContent).toBe('Upload interrupted')
    fireEvent.click(view.getByRole('button', { name: 'file.retry: notes.txt' }))
    expect(onRetryFileUpload).toHaveBeenCalledWith(file.id)
    fireEvent.click(view.getByRole('button', { name: 'file.remove: notes.txt' }))
    expect(onRemoveFile).toHaveBeenCalledWith(file.id)
  })

  it('rejects a dropped directory before queueing any attachments', () => {
    const onAddImages = vi.fn()
    const onRejectDirectory = vi.fn()
    render(<ComposerAttachments {...props({ canAcceptFiles: true, onAddImages, onRejectDirectory })} />)
    fireEvent.drop(document.body, { dataTransfer: { types: ['Files'], files: [],
      items: [{ webkitGetAsEntry: () => ({ isDirectory: true }) }] } })
    expect(onRejectDirectory).toHaveBeenCalledOnce()
    expect(onAddImages).not.toHaveBeenCalled()
  })
  it('accepts file drops anywhere on the document and keeps non-file drags native', () => {
    const onAddImages = vi.fn()
    const view = render(<ComposerAttachments {...props({
      onAddImages,
      dropLimits: { count: 20, size: '5MB' },
    })} />)

    expect(fireEvent.dragEnter(document.body, { dataTransfer: null })).toBe(true)
    const textTransfer = { types: ['text/plain'], files: [], dropEffect: 'none' }
    expect(fireEvent.dragEnter(document.body, { dataTransfer: textTransfer })).toBe(true)
    expect(fireEvent.dragOver(document.body, { dataTransfer: textTransfer })).toBe(true)
    expect(fireEvent.drop(document.body, { dataTransfer: textTransfer })).toBe(true)
    expect(view.queryByRole('status')).toBeNull()

    const image = attachment('dropped').file
    const dataTransfer = { types: ['Files'], files: [image], items: [], dropEffect: 'none' }
    expect(fireEvent.dragEnter(document.body, { dataTransfer })).toBe(false)
    expect(view.getByRole('status').textContent).toContain('Drag images here to add them')
    expect(view.getByRole('status').textContent).toContain('Up to 20 images, 5MB each')
    expect(fireEvent.dragOver(document.body, { dataTransfer })).toBe(false)
    expect(dataTransfer.dropEffect).toBe('copy')
    expect(fireEvent.drop(document.body, { dataTransfer })).toBe(false)
    expect(onAddImages).toHaveBeenCalledWith([image])
    expect(view.queryByRole('status')).toBeNull()
  })

  it('tracks nested file drags and clears an aborted drag', () => {
    const view = render(<ComposerAttachments {...props()} />)
    const dataTransfer = { types: ['Files'], files: [], items: [], dropEffect: 'none' }
    fireEvent.dragLeave(document.body, {
      dataTransfer: { types: ['text/plain'], files: [], dropEffect: 'none' },
    })
    fireEvent.dragEnter(document.body, { dataTransfer })
    fireEvent.dragEnter(document.body, { dataTransfer })
    fireEvent.dragLeave(document.body, { dataTransfer, clientX: 5, clientY: 5 })
    expect(view.getByRole('status')).toBeTruthy()
    fireEvent.dragLeave(document.body, { dataTransfer, clientX: 5, clientY: 5 })
    expect(view.queryByRole('status')).toBeNull()
    fireEvent.dragEnter(document.documentElement, { dataTransfer })
    const leftViewport = new Event('dragleave', { bubbles: true, cancelable: true })
    Object.defineProperties(leftViewport, {
      dataTransfer: { value: dataTransfer },
      clientX: { value: -1 },
      clientY: { value: 5 },
    })
    fireEvent(document.documentElement, leftViewport)
    expect(view.queryByRole('status')).toBeNull()
    fireEvent.dragEnter(document.body, { dataTransfer })
    fireEvent.dragEnd(window, { dataTransfer })
    expect(view.queryByRole('status')).toBeNull()
  })

  it('shows a blocked drop without forwarding its files', () => {
    const onAddImages = vi.fn()
    const view = render(<ComposerAttachments {...props({ canAcceptDrop: false, onAddImages })} />)
    const image = attachment('blocked').file
    const dataTransfer = { types: ['Files'], files: [image], items: [], dropEffect: 'copy' }
    fireEvent.dragEnter(document.body, { dataTransfer })
    expect(view.getByRole('status').textContent).toBe('Images cannot be added right now')
    fireEvent.dragOver(document.body, { dataTransfer })
    expect(dataTransfer.dropEffect).toBe('none')
    fireEvent.drop(document.body, { dataTransfer })
    expect(onAddImages).not.toHaveBeenCalled()
    expect(view.queryByRole('status')).toBeNull()
  })

  it('routes rail removal and closes previews on Escape or attachment removal', () => {
    const onRemoveImage = vi.fn()
    const image = attachment('draft-1', 'pixel.png')
    const initial = props({ attachments: [image], onRemoveImage })
    const view = render(<ComposerAttachments {...initial} />)

    fireEvent.click(view.getByRole('button', { name: 'Remove image pixel.png' }))
    expect(onRemoveImage).toHaveBeenCalledWith(image.id)
    fireEvent.click(view.getByTitle('View original'))
    expect(view.getByRole('dialog', { name: 'Original image preview' })).toBeTruthy()
    view.rerender(<ComposerAttachments {...props({ attachments: [], onRemoveImage })} />)
    expect(view.queryByRole('dialog', { name: 'Original image preview' })).toBeNull()

    view.rerender(<ComposerAttachments {...initial} />)
    fireEvent.click(view.getByTitle('View original'))
    fireEvent.keyDown(window, { key: 'Escape' })
    expect(view.queryByRole('dialog', { name: 'Original image preview' })).toBeNull()
  })

  it('labels an unnamed attachment and its original-image preview', () => {
    const image = attachment('unnamed', '')
    const view = render(<ComposerAttachments {...props({ attachments: [image] })} />)
    expect(view.getByAltText('Pending images')).toBeTruthy()
    fireEvent.click(view.getByTitle('View original'))
    expect(view.getByAltText('Original image')).toBeTruthy()
  })

  it('renders browser annotations as text-file cards with per-file comments', () => {
    const item = annotation('annotation-1')
    const onComment = vi.fn()
    const onRemove = vi.fn()
    const view = render(<ComposerAttachments {...props({
      browserAnnotations: [item],
      onUpdateBrowserAnnotationComment: onComment,
      onRemoveBrowserAnnotation: onRemove,
    })} />)

    expect(view.getByRole('group', { name: 'Pending browser annotations' })).toBeTruthy()
    const comment = view.getByRole('textbox', { name: 'Add a comment…: browser-annotation.html.txt' })
    expect(comment.getAttribute('placeholder')).toBe('Add a comment…')
    fireEvent.change(comment, { target: { value: 'click this button' } })
    expect(onComment).toHaveBeenCalledWith(item.id, 'click this button')
    fireEvent.click(view.getByRole('button', { name: 'Remove browser annotation browser-annotation.html.txt' }))
    expect(onRemove).toHaveBeenCalledWith(item.id)
  })

  it('labels unnamed browser annotations and keeps comments read-only without an editor', () => {
    const view = render(<ComposerAttachments {...props({ browserAnnotations: [annotation('unnamed', '')] })} />)
    const comment = view.getByRole('textbox', { name: 'Add a comment…: Pending browser annotations' })
    expect(comment).toHaveProperty('readOnly', true)
    expect(view.getByTitle('Pending browser annotations')).toBeTruthy()
  })
})
