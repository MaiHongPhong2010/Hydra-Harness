/** Credential-free connector status and explicit account actions. */
import { useEffect, useRef, useState } from 'react'
import { Button, Modal } from '@hydraharness/harness-client-ui-primitives'
import type { HostObservable, InjectFace, PropsLocale, PropsRuntime } from '@hydraharness/harness-client-ui-slots'
import type { AccountState, AccountView } from './types.ts'
import { authorizationUrl } from './api.ts'
import css from './AccountsTab.module.css'

/** Actions and observable account state supplied by the plugin lifetime. */
export interface AccountsInjected {
  hooks: { accounts: HostObservable<AccountState> }
  start: (id: string, operation: string, confirmed?: boolean) => Promise<void>
  cancel: (id: string, operationId: string) => Promise<void>
  refresh: () => Promise<void>
  setVisible: (visible: boolean) => void
  /** Existing desktop system-browser bridge, when the page runs inside the desktop shell. */
  openExternal?: (url: string) => Promise<void>
}

/** Props bound by the Settings slot renderer. */
export type AccountsTabProps = PropsRuntime<'settings.plugins.tab'> & PropsLocale<'connectorAccounts'> & InjectFace<AccountsInjected>

const confirmationCopy = {
  disconnect: { title: 'disconnectTitle', body: 'disconnectBody', action: 'disconnect' },
  'replace-bot': { title: 'replaceBotTitle', body: 'replaceBotBody', action: 'replaceBot' },
  'replace-app': { title: 'replaceAppTitle', body: 'replaceAppBody', action: 'replaceApp' },
  'sign-out': { title: 'signOutTitle', body: 'signOutBody', action: 'signOut' },
} as const

const reauthorizationCopy = {
  scope: 'scopeRequired',
  rejected: 'authorizationRejected',
  expired: 'authorizationExpired',
  binding: 'authorizationBindingChanged',
} as const

function outcomeKey(account: AccountView): 'succeeded' | 'failed' | 'cancelled' | 'timeout' | 'outputLimit' {
  if (account.lastOutcome?.status !== 'failed') return account.lastOutcome?.status ?? 'succeeded'
  switch (account.lastOutcome.error?.code) {
    case 'timed-out': return 'timeout'
    case 'output-limit': return 'outputLimit'
    default: return 'failed'
  }
}

/**
 * Render credential-free account state and acknowledged operations.
 * @param props - Settings owner props, localized copy and native account actions.
 * @returns the account list and account-operation confirmation dialog.
 */
export function AccountsTab({ active, query, useAccounts, start, cancel, refresh, setVisible, openExternal, t }: AccountsTabProps) {
  const state = useAccounts(value => value)
  const lifetime = useRef(0)
  const [linkFailure, setLinkFailure] = useState<{ accountId: string; operationId: string }>()
  const [confirmation, setConfirmation] = useState<{
    id: string
    title: string
    operation: string
    kind: keyof typeof confirmationCopy
  } | null>(null)
  const copy = confirmationCopy[confirmation?.kind ?? 'disconnect']
  useEffect(() => { setVisible(active); return () => { setVisible(false) } }, [active, setVisible])
  useEffect(() => () => { lifetime.current++ }, [])
  const needle = query.toLocaleLowerCase().trim()
  const accounts = state.accounts.filter(entry => `${entry.title} ${entry.packageName} ${entry.hint}`.toLocaleLowerCase().includes(needle))
  return (
    <div className={css.page}>
      <div className={css.toolbar}>
        <Button size="sm" variant="outline" onClick={() => { void refresh() }}>{t('refresh')}</Button>
      </div>
      {state.error && <p className={css.error} role="alert">{t('error')}</p>}
      {accounts.length === 0 && <p className={css.note}>{t('empty')}</p>}
      {accounts.map((account) => {
        const busy = state.pending.includes(account.id) || account.active !== undefined
        const ownsOperation = account.active?.phase === 'running' && state.authorizationIds.includes(account.active.id)
        const link = ownsOperation ? authorizationUrl(account.active?.authorizationUrl, account.id) : undefined
        return (
          <section className={css.account} key={account.id} aria-label={account.title} aria-busy={busy}>
            <div className={css.heading}>
              <h3 className={css.title}>{account.title}</h3>
              <span className={css.state} role="status">{account.active === undefined ? t(account.reauthorizationReason === undefined ? account.state : 'reconnectRequired')
                : t(account.active.phase === 'cancelling' ? 'cancelling' : account.active.stage ?? 'running')}</span>
            </div>
            <p className={css.package}>{account.packageName}</p>
            {account.hint !== '' && <p className={css.note}>{account.hint}</p>}
            {account.reauthorizationReason !== undefined
              && <p className={css.note}>{t(reauthorizationCopy[account.reauthorizationReason])}</p>}
            {account.botId !== undefined && <p className={css.note}>{t('botId').replace('{id}', account.botId)}</p>}
            {account.appId !== undefined && <p className={css.note}>{t('appId').replace('{id}', account.appId)}</p>}
            {account.state === 'connected' && account.userName !== undefined && <p className={css.note}>{t('userName').replace('{name}', account.userName)}</p>}
            {ownsOperation && account.active?.authorizationUrl !== undefined && link === undefined && <p role="alert" className={css.error}>{t('invalidLink')}</p>}
            {link !== undefined && <a className={css.link} href={link} target="_blank" rel="noopener noreferrer"
              onClick={openExternal === undefined ? undefined : (event) => {
                if (account.active === undefined) return
                event.preventDefault()
                const operationId = account.active.id
                const token = lifetime.current
                setLinkFailure(undefined)
                void openExternal(link).catch(() => {
                  if (lifetime.current === token) setLinkFailure({ accountId: account.id, operationId })
                })
              }}>{t('authorize')}</a>}
            {link !== undefined && linkFailure?.accountId === account.id && linkFailure.operationId === account.active?.id
              && <p className={css.error} role="alert">{t('openBrowserFailed')}</p>}
            <div className={css.actions}>
              {account.operations.map(operation => (
                <Button key={operation.id} size="sm" variant="outline" disabled={busy} onClick={() => {
                  if (operation.confirmation !== undefined || operation.id === 'disconnect') {
                    setConfirmation({ id: account.id, title: account.title, operation: operation.id,
                      kind: operation.confirmation ?? 'disconnect' })
                  } else void start(account.id, operation.id)
                }}>
                  {operation.label}
                </Button>
              ))}
              {account.active?.cancellable === true && (
                <Button size="sm" variant="outline" disabled={state.pending.includes(account.id) || account.active.phase === 'cancelling'}
                  onClick={() => { if (account.active !== undefined) void cancel(account.id, account.active.id) }}>
                  {account.active.phase === 'cancelling' ? t('cancelling') : t('cancel')}
                </Button>
              )}
            </div>
            {account.active === undefined && account.lastOutcome !== undefined
              && (account.reauthorizationReason === undefined || account.lastOutcome.status !== 'succeeded') && (
              <p className={account.lastOutcome.status === 'failed' ? css.error : css.note} role={account.lastOutcome.status === 'failed' ? 'alert' : 'status'}>
                {t(outcomeKey(account))}
              </p>
            )}
          </section>
        )
      })}
      <Modal open={confirmation !== null} onClose={() => { setConfirmation(null) }} closeLabel={t('close')}
        title={t(copy.title).replace('{title}', confirmation?.title ?? '')}
        description={t(copy.body)}
        footer={<>
          <Button variant="ghost" onClick={() => { setConfirmation(null) }}>{t('cancel')}</Button>
          <Button variant="primary" onClick={() => {
            if (confirmation?.kind === 'disconnect') void start(confirmation.id, confirmation.operation)
            else if (confirmation !== null) void start(confirmation.id, confirmation.operation, true)
            setConfirmation(null)
          }}>{t(copy.action)}</Button>
        </>}
      />
    </div>
  )
}
