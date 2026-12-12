/** One visible account notification, anchored to the Settings launcher. */
import { useEffect, useRef } from 'react'
import type { HostObservable, InjectFace, PropsLocale, PropsRuntime } from '@hydraharness/harness-client-ui-slots'
import { Button, IconCloseOutline16 } from '@hydraharness/harness-client-ui-primitives'
import type { AccountNotice } from './controller.ts'
import type { AccountNoticeKey } from './locales.ts'
import css from './AccountNotices.module.css'

/** Notification state and actions supplied by the existing Models plugin. */
export interface AccountNoticesInjected {
  hooks: { notices: HostObservable<{ notices: readonly AccountNotice[] }> }
  shown: (id: AccountNotice['id']) => void
  ctaClicked: (id: AccountNotice['id']) => void
  dismiss: (id: AccountNotice['id']) => void
  refresh: () => void
}

declare module '@hydraharness/harness-client-ui-slots' {
  interface LocaleNamespaceMap {
    /** Notification chrome; server-owned text retains its supplied language. */
    'account.notifications': AccountNoticeKey
  }
}

/** Framework-owned launcher facts plus feature state and translated chrome. */
export type AccountNoticesProps = PropsRuntime<'settings.launcher.notifications'>
  & InjectFace<AccountNoticesInjected> & PropsLocale<'account.notifications'>

/**
 * Render the foreground card and report presentation only after a visible frame.
 * @param props - launcher navigation, shared notice state, and event actions.
 * @returns the foreground card, or null when the account has no notifications.
 */
export function AccountNotices({ useNotices, shown, ctaClicked, dismiss, refresh, settingsOpen, openAccounts, t }: AccountNoticesProps) {
  const notices = useNotices(state => state.notices)
  const notice = notices[0]
  useEffect(() => { if (settingsOpen) refresh() }, [refresh, settingsOpen])
  return notice === undefined ? null : <NoticeCard key={notice.id} notice={notice} count={notices.length}
    shown={shown} ctaClicked={ctaClicked} dismiss={dismiss} openAccounts={openAccounts} t={t} />
}

function assertNever(_target: never): never {
  throw new Error('Unsupported account notification target.')
}

function NoticeCard({ notice, count, shown, ctaClicked, dismiss, openAccounts, t }: {
  notice: AccountNotice
  count: number
} & Pick<AccountNoticesProps, 'shown' | 'ctaClicked' | 'dismiss' | 'openAccounts' | 't'>) {
  const card = useRef<HTMLElement>(null)
  useEffect(() => {
    const deadline = notice.displayUntil === null ? NaN : Date.parse(notice.displayUntil)
    if (Number.isNaN(deadline)) return
    let timer: ReturnType<typeof setTimeout>
    const check = (): void => {
      if (Date.now() >= deadline) { shown(notice.id); return }
      timer = setTimeout(check, Math.min(deadline - Date.now(), 2_147_483_647))
    }
    check()
    return () => { clearTimeout(timer) }
  }, [notice.displayUntil, notice.id, shown])

  useEffect(() => {
    const element = card.current
    if (element === null) return
    let intersecting = false
    let frame: number | undefined
    let task: ReturnType<typeof setTimeout> | undefined
    let reported = false
    const live = (): boolean => notice.displayUntil === null || Number.isNaN(Date.parse(notice.displayUntil))
      || Date.parse(notice.displayUntil) > Date.now()
    const visible = (): boolean => intersecting && document.visibilityState !== 'hidden' && !element.closest('[hidden]')
    const attempt = (): void => {
      if (reported || frame !== undefined || task !== undefined || !live() || !visible()) return
      frame = requestAnimationFrame(() => {
        frame = undefined
        task = setTimeout(() => {
          task = undefined
          if (!reported && live() && visible()) { reported = true; shown(notice.id) }
        }, 0)
      })
    }
    const observer = new IntersectionObserver((entries) => {
      for (const entry of entries) { intersecting = entry.isIntersecting; attempt() }
    })
    observer.observe(element)
    document.addEventListener('visibilitychange', attempt)
    return () => {
      observer.disconnect()
      document.removeEventListener('visibilitychange', attempt)
      if (frame !== undefined) cancelAnimationFrame(frame)
      if (task !== undefined) clearTimeout(task)
    }
  }, [notice.id, notice.displayUntil, shown])

  return <aside ref={card} className={css.card} data-account-notice={notice.id} aria-label={notice.title}>
    <header className={css.header}>
      <h3 className={css.title}>{notice.title}</h3>
      <Button size="sm" variant="outline" aria-label={t('close')} onClick={() => { dismiss(notice.id) }}><IconCloseOutline16 /></Button>
    </header>
    <p className={css.body}>{notice.body}</p>
    {notice.actions.length === 0 ? null : <div className={css.actions}>
      {notice.actions.map((action, index) => <Button key={index} size="sm" variant={action.style === 'primary' ? 'primary' : 'outline'}
        onClick={() => {
          switch (action.target.type) {
            case 'dismiss': dismiss(notice.id); break
            case 'app_route': ctaClicked(notice.id); openAccounts(); break
            default: assertNever(action.target)
          }
        }}>{action.label}</Button>)}
    </div>}
    {count <= 1 ? null : <small className={css.more}>{t('more', { count: count - 1 })}</small>}
  </aside>
}
