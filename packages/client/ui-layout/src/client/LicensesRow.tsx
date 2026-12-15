/** The General settings page shows the dependency notices bundled with this client. */
import { useState } from 'react'
import { Button, MarkdownText, Modal, PreferenceActionRow } from '@hydraharness/harness-client-ui-primitives'
import type { PropsLocale, PropsRuntime } from '@hydraharness/harness-client-ui-slots'
import { artifactNotices } from './artifact-notices.ts'
import css from './LicensesRow.module.css'

/**
 * @param props - row locale.
 * @returns a dialog with linked package names, licenses and vendored notices.
 */
export function LicensesRow({ t }: PropsRuntime<'settings.general.general.item'> & PropsLocale<'settings.desktop'>) {
  const [open, setOpen] = useState(false)
  return <PreferenceActionRow title={t('licenses.title')} description={t('licenses.description')}>
    <Button size="sm" onClick={() => { setOpen(true) }}>{t('licenses.view')}</Button>
    <Modal open={open} onClose={() => { setOpen(false) }} title={t('licenses.title')} className={css.dialog ?? ''}>
      <div className={css.notices}>
        <MarkdownText text={artifactNotices} />
      </div>
    </Modal>
  </PreferenceActionRow>
}
