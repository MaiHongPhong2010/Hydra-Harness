/** Standalone-chat storage root owned by the Host workspace registry. */
import { Button, PreferenceRow } from '@hydraharness/harness-client-ui-primitives'
import { useEffect, useState } from 'react'
import type { HostObservable, InjectFace, PropsLocale, PropsRenderSlots, PropsRuntime } from '@hydraharness/harness-client-ui-slots'
import type { SettingsScopeSnapshot } from '@hydraharness/harness-client-runtime/client'

/** Acknowledged workspace-root preference and Host directory picker. */
export interface ProjectlessFolderInjected {
  save: (root: string) => Promise<void>
  hooks: { tasks: HostObservable<SettingsScopeSnapshot<{ root: string }>>; directoryFlow: HostObservable<boolean> }
}
type Props = PropsRuntime<'settings.general.general.item'> & PropsLocale<'workspace'> & PropsRenderSlots<'settings.general.taskRoot.directoryFlow'> & InjectFace<ProjectlessFolderInjected>
/** @param props - accepted root and owning operations. @returns the scalar root preference. */
export function ProjectlessFolderRow({ useTasks, useDirectoryFlow, save, renderSlot, t }: Props) {
  const state = useTasks(value => value)
  const canPick = useDirectoryFlow(value => value)
  const [open, setOpen] = useState(false)
  const [saving, setSaving] = useState(false)
  const [error, setError] = useState<string>()
  useEffect(() => { if (!canPick) setOpen(false) }, [canPick])
  if (state.value === undefined) return null
  return <PreferenceRow title={t('tasks.title')} description={t('tasks.description')} value={state.value.root}
    disabled={!state.writable} onChange={value => save(String(value))} savingLabel={t('tasks.saving')} appliesLabel={t('tasks.applies')}>
    {canPick && <Button size="sm" disabled={!state.writable || open || saving} onClick={() => {
      setError(undefined)
      setOpen(true)
    }}>{t('tasks.change')}</Button>}
    {renderSlot('settings.general.taskRoot.directoryFlow', {
      open: canPick && open,
      busy: saving,
      onCancel: () => { setOpen(false) },
      onError: (message) => { setOpen(false); setError(message) },
      onPicked: (path) => {
        setSaving(true)
        void save(path).catch((failure: unknown) => {
          setError(failure instanceof Error ? failure.message : String(failure))
        }).finally(() => { setSaving(false); setOpen(false) })
      },
    })}
    {error !== undefined && <div role="alert">{error}</div>}
  </PreferenceRow>
}
