/** Entry point for the HTTPS Host's browser access controls. */
import type { PropsLocale, PropsRuntime } from '@hydraharness/harness-client-ui-slots'
import css from './RemoteAccessLink.module.css'

type Props = PropsRuntime<'settings.general.general.item'> & PropsLocale<'settings'>

/**
 * Open the current Host's browser access page in a separate tab.
 * @param props - Settings row props and translated label.
 * @returns the local access-management link.
 */
export function RemoteAccessLink({ t }: Props) {
  return <div className={css.row}>
    <a href="/remote-access" target="_blank" rel="noopener noreferrer">{t('remoteAccess')}</a>
  </div>
}
