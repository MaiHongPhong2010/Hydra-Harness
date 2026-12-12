import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import type {
  ComposerAttachment, ComposerAttachmentsProps,
} from '@hydraharness/harness-client-ui-conversation/client'
import { IconCloseOutline16, IconPaperclipOutline16 } from '@hydraharness/harness-client-ui-primitives'
import { AttachmentRail } from '../AttachmentRail.tsx'
import type { AttachmentRailItem } from '../AttachmentRail.tsx'
import { DropOverlay } from '../DropOverlay.tsx'
import { ImageLightbox } from '../ImageLightbox.tsx'
import { attachmentRailLabels, dropOverlayLabels, lightboxLabels } from './labels.ts'
import css from './ComposerAttachments.module.css'

/** Rail item retaining its browser-owned attachment for callbacks. */
interface ComposerRailItem extends AttachmentRailItem {
  attachment: ComposerAttachment
}

/** Draft-image rail, document drop target, and original-image preview slot entry. */
export function ComposerAttachments({
  attachments, imageUploads = {}, onRetryImageUpload, files = [], fileUploads = {}, canAcceptFiles = false, onRemoveFile, onRetryFileUpload,
  onRejectDirectory, browserAnnotations = [], canAcceptDrop, onAddImages, onRemoveImage,
  onRemoveBrowserAnnotation, onUpdateBrowserAnnotationComment, dropLimits, t,
}: ComposerAttachmentsProps) {
  const [preview, setPreview] = useState<ComposerAttachment | null>(null)
  const [dragActive, setDragActive] = useState(false)
  const dragDepth = useRef(0)
  const closePreview = useCallback(() => { setPreview(null) }, [])

  useEffect(() => {
    if (preview !== null && !attachments.some(attachment => attachment.id === preview.id)) setPreview(null)
  }, [attachments, preview])

  useEffect(() => {
    const fileTransfer = (event: globalThis.DragEvent): DataTransfer | null => {
      const dataTransfer = event.dataTransfer
      if (dataTransfer === null || !dataTransfer.types.includes('Files')) return null
      return dataTransfer
    }
    const reset = (): void => {
      dragDepth.current = 0
      setDragActive(false)
    }
    const onDragEnter = (event: globalThis.DragEvent): void => {
      if (fileTransfer(event) === null) return
      event.preventDefault()
      dragDepth.current += 1
      setDragActive(true)
    }
    const onDragOver = (event: globalThis.DragEvent): void => {
      const dataTransfer = fileTransfer(event)
      if (dataTransfer === null) return
      event.preventDefault()
      dataTransfer.dropEffect = canAcceptDrop ? 'copy' : 'none'
    }
    const onDragLeave = (event: globalThis.DragEvent): void => {
      if (fileTransfer(event) === null) return
      dragDepth.current = Math.max(0, dragDepth.current - 1)
      if (dragDepth.current === 0) setDragActive(false)
      const leftViewport = event.clientX <= 0 || event.clientY <= 0
        || event.clientX >= window.innerWidth || event.clientY >= window.innerHeight
      if ((event.target === document.documentElement || event.target === document.body) && leftViewport) reset()
    }
    const onDrop = (event: globalThis.DragEvent): void => {
      const dataTransfer = fileTransfer(event)
      if (dataTransfer === null) return
      event.preventDefault()
      reset()
      if (canAcceptDrop && [...dataTransfer.items].some(item => item.webkitGetAsEntry()?.isDirectory === true)) {
        onRejectDirectory?.()
        return
      }
      if (canAcceptDrop) onAddImages([...dataTransfer.files])
    }
    document.addEventListener('dragenter', onDragEnter)
    document.addEventListener('dragover', onDragOver)
    document.addEventListener('dragleave', onDragLeave)
    document.addEventListener('drop', onDrop)
    window.addEventListener('dragend', reset)
    return () => {
      document.removeEventListener('dragenter', onDragEnter)
      document.removeEventListener('dragover', onDragOver)
      document.removeEventListener('dragleave', onDragLeave)
      document.removeEventListener('drop', onDrop)
      window.removeEventListener('dragend', reset)
    }
  }, [canAcceptDrop, onAddImages, onRejectDirectory])

  const railItems = useMemo<ComposerRailItem[]>(() => attachments.map((attachment) => {
    const upload = imageUploads[attachment.id]
    return {
      id: attachment.id,
      previewUrl: attachment.previewUrl,
      alt: attachment.file.name || t('image.pending'),
      removeLabel: t('image.remove', { name: attachment.file.name }),
      attachment,
      ...upload === undefined ? {} : { upload: {
        status: upload.status,
        label: t(upload.status === 'uploading' ? 'image.uploading'
          : upload.status === 'ready' ? 'image.ready' : 'image.uploadFailed'),
        ...upload.status === 'uploading' ? {
          loaded: upload.loaded,
          total: upload.total ?? attachment.file.size,
        } : {},
        ...upload.status === 'error' ? { error: upload.message } : {},
        retryLabel: t('image.retry', { name: attachment.file.name }),
        retryText: t('file.retryAction'),
      } },
    }
  }), [attachments, imageUploads, t])

  return (
    <>
      {dragActive && (
        <DropOverlay
          disabled={!canAcceptDrop}
          labels={canAcceptFiles && canAcceptDrop
            ? { title: t('file.dropTitle'), desc: t('file.dropDesc') }
            : dropOverlayLabels(t, canAcceptDrop, dropLimits)}
        />
      )}
      {files.length > 0 && <div className={css.annotationRail} role="group" aria-label={t('file.pending')}>
        {files.map((attachment) => {
          const name = attachment.file.name
          const upload = fileUploads[attachment.id]
          const pending = upload === undefined || upload.status === 'uploading'
          return <div key={attachment.id} className={css.annotationCard} data-file-status={upload?.status ?? 'uploading'}>
            <span className={css.annotationIcon} aria-hidden="true"><IconPaperclipOutline16 size={16} /></span>
            <div className={css.annotationMeta}>
              <span className={css.annotationName} title={name}>{name}</span>
              <span className={css.fileMeta}>{t('file.size', { bytes: attachment.file.size.toLocaleString() })}</span>
              {pending && <>
                <span className={css.fileMeta} role="status">{t('file.uploading', { name })}</span>
                <progress className={css.fileProgress} aria-label={t('file.uploading', { name })}
                  value={upload?.status === 'uploading' ? upload.loaded : 0}
                  max={Math.max(1, upload?.status === 'uploading' ? upload.total ?? attachment.file.size : attachment.file.size)} />
              </>}
              {upload?.status === 'ready' && <span className={css.fileMeta}>{t('file.ready')}</span>}
              {upload?.status === 'error' && <>
                <span className={css.fileError} role="alert">{upload.message}</span>
                <button type="button" className={css.fileRetry} aria-label={t('file.retry', { name })}
                  disabled={onRetryFileUpload === undefined}
                  onClick={onRetryFileUpload === undefined ? undefined : () => { onRetryFileUpload(attachment.id) }}>
                  {t('file.retryAction')}
                </button>
              </>}
            </div>
            <button type="button" className={css.annotationRemove} aria-label={t('file.remove', { name })}
              disabled={onRemoveFile === undefined}
              onClick={onRemoveFile === undefined ? undefined : () => { onRemoveFile(attachment.id) }}>
              <IconCloseOutline16 size={14} />
            </button>
          </div>
        })}
      </div>}
      {browserAnnotations.length > 0 && (
        <div className={css.annotationRail} role="group" aria-label={t('browserAnnotation.pending')}>
          {browserAnnotations.map((annotation) => {
            const name = annotation.file.name || t('browserAnnotation.pending')
            return (
              <div key={annotation.id} className={css.annotationCard}>
                <span className={css.annotationIcon} aria-hidden="true">
                  <IconPaperclipOutline16 size={16} />
                </span>
                <div className={css.annotationMeta}>
                  <span className={css.annotationName} title={name}>{name}</span>
                  <input data-hydra-control="compact"
                    className={css.annotationComment}
                    type="text"
                    value={annotation.comment}
                    placeholder={t('browserAnnotation.comment')}
                    aria-label={`${t('browserAnnotation.comment')}: ${name}`}
                    readOnly={onUpdateBrowserAnnotationComment === undefined}
                    onChange={(event) => {
                      onUpdateBrowserAnnotationComment?.(annotation.id, event.target.value)
                    }}
                  />
                </div>
                <button
                  type="button"
                  className={css.annotationRemove}
                  aria-label={t('browserAnnotation.remove', { name })}
                  disabled={onRemoveBrowserAnnotation === undefined}
                  onClick={() => { onRemoveBrowserAnnotation?.(annotation.id) }}
                >
                  <IconCloseOutline16 size={14} />
                </button>
              </div>
            )
          })}
        </div>
      )}
      {railItems.length > 0 && (
        <div className={css.rail}>
          <AttachmentRail
            items={railItems}
            labels={attachmentRailLabels(t)}
            onOpen={(item) => { setPreview(item.attachment) }}
            onRemove={(item) => { onRemoveImage(item.attachment.id) }}
            onRetry={onRetryImageUpload === undefined ? undefined : (item) => { onRetryImageUpload(item.attachment.id) }}
          />
        </div>
      )}
      {preview !== null && (
        <ImageLightbox
          src={preview.previewUrl}
          alt={preview.file.name || t('image.original')}
          labels={lightboxLabels(t)}
          onClose={closePreview}
        />
      )}
    </>
  )
}
