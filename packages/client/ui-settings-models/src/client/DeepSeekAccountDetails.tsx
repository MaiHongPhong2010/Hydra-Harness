/** Independent Platform profile and wallet reads for the exact visible authorization account. */
import { useEffect, useState } from 'react'
import type { ReactNode } from 'react'
import type {
  AuthorizationEntryView, DeepSeekAccountBalanceValue, DeepSeekAccountProfileValue, DeepSeekAccountWallet, IApiClient,
} from '@hydraharness/harness-api-remotes/client'
import { Button } from '@hydraharness/harness-client-ui-primitives'
import type { en } from './locales.ts'
import styles from './ModelsSection.module.css'

type AccountApi = Pick<NonNullable<IApiClient['deepseekAccount']>, 'profile' | 'balance'>

function positive(balance: string): boolean {
  return !balance.startsWith('-') && /[1-9]/u.test(balance.split(/[eE]/u, 1)[0] ?? '')
}

function Wallets({ values }: { values: readonly DeepSeekAccountWallet[] }): ReactNode {
  return <p className={styles['deepseekWallets']}>
    {values.map((wallet, index) => <span key={`${wallet.currency}-${index}`}>{wallet.currency} {wallet.balance}</span>)}
  </p>
}

/**
 * Query profile and balances without delaying either result for its sibling.
 * @param props - current account identity, optional fixed Platform destinations, and query methods.
 * @returns account details; superseded or unmounted requests never update the view.
 */
export function DeepSeekAccountDetails({ accountId, api, links, disabled, t }: {
  accountId: string
  api: AccountApi
  links: AuthorizationEntryView['platformLinks']
  disabled: boolean
  t: (key: keyof typeof en) => string
}): ReactNode {
  const [profile, setProfile] = useState<DeepSeekAccountProfileValue>()
  const [balance, setBalance] = useState<DeepSeekAccountBalanceValue>()
  const [refresh, setRefresh] = useState(0)
  useEffect(() => {
    const controller = new AbortController()
    const request = { accountId, client: { locale: navigator.language, timezoneOffsetSeconds: -new Date().getTimezoneOffset() * 60 } }
    setProfile(undefined)
    setBalance(undefined)
    void api.profile(request, controller.signal).then((response) => {
      if (!controller.signal.aborted) setProfile(response.result.ok ? response.result.value : { status: 'failed' })
    }, () => {
      if (!controller.signal.aborted) setProfile({ status: 'failed' })
    })
    void api.balance(request, controller.signal).then((response) => {
      if (!controller.signal.aborted) setBalance(response.result.ok ? response.result.value : { status: 'failed' })
    }, () => {
      if (!controller.signal.aborted) setBalance({ status: 'failed' })
    })
    return () => { controller.abort() }
  }, [accountId, api, refresh])
  const bonus = balance?.status === 'ready' ? balance.bonusWallets.filter(wallet => positive(wallet.balance)) : []
  return <div className={styles['deepseekDetails']} role="group" aria-label={t('deepseekAccountDetails')}>
    <section className={styles['usageGroup']} aria-label={t('deepseekProfile')} aria-busy={profile === undefined}>
      <h4>{t('deepseekProfile')}</h4>
      {profile === undefined ? <p className={styles['usageStatus']} role="status">{t('deepseekProfileLoading')}</p>
        : profile?.status !== 'ready' ? <p className={styles['usageStatus']}>{t('deepseekProfileUnavailable')}</p>
          : <p className={styles['deepseekIdentity']}>
            {profile.value.name === null ? null : <strong>{profile.value.name}</strong>}
            <span>{profile.value.contact ?? t('deepseekContactUnavailable')}</span>
          </p>}
    </section>
    <section className={styles['usageGroup']} aria-label={t('deepseekBalance')} aria-busy={balance === undefined}>
      <h4>{t('deepseekBalance')}</h4>
      {balance === undefined ? <p className={styles['usageStatus']} role="status">{t('deepseekBalanceLoading')}</p>
        : balance?.status !== 'ready' || balance.value.length === 0
          ? <p className={styles['usageStatus']}>{t('deepseekBalanceUnavailable')}</p>
          : <Wallets values={balance.value} />}
      {bonus.length === 0 ? null : <>
        <h4>{t('deepseekBonusBalance')}</h4>
        <Wallets values={bonus} />
      </>}
    </section>
    <div className={`${styles['accountControls']} ${styles['deepseekDetailActions']}`}>
      <Button size="sm" variant="outline" disabled={disabled} onClick={() => { setRefresh(value => value + 1) }}>
        {t('deepseekDetailsRefresh')}
      </Button>
      {links === undefined ? null : <>
        <a className={styles['link']} href={links.usageUrl} target="_blank" rel="noopener noreferrer">{t('deepseekPlatformUsage')}</a>
        <a className={styles['link']} href={links.topUpUrl} target="_blank" rel="noopener noreferrer">{t('deepseekPlatformTopUp')}</a>
      </>}
    </div>
  </div>
}
