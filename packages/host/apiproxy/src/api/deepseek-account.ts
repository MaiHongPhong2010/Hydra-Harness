/** Native DeepSeek account queries carrying only client-safe values. */

import type { Branded } from '@hydraharness/harness-brand'
import type { JsonValue } from '@hydraharness/harness-session/types'
import type { AuthorizationAccountView } from './authorization.ts'
import type { RpcResponse } from './rpc.ts'

/** UI identity used by the Host to derive Platform request headers. */
export interface DeepSeekAccountClientMetadata {
  readonly version?: string
  readonly locale?: string
  /** Seconds east of UTC. */
  readonly timezoneOffsetSeconds?: number
}

/** Current authorization-list account identity; never a token or Platform user id. */
export interface DeepSeekAccountRequest {
  readonly accountId: AuthorizationAccountView['id']
  readonly client?: DeepSeekAccountClientMetadata
}

/** Platform user identity, independent of the local authorization record. */
export type DeepSeekAccountUserId = Branded<'DeepSeekAccountUserId'>
/** Notification identity retained across devices, sign-ins, and languages. */
export type DeepSeekAccountNotificationId = Branded<'DeepSeekAccountNotificationId'>

/** Display identity whose contact retains Platform masking. */
export interface DeepSeekAccountProfile {
  readonly id: DeepSeekAccountUserId | null
  readonly name: string | null
  readonly contact: string | null
  readonly avatarUrl?: string | null
}

/** Recharge or bonus wallet; decimal strings preserve server precision. */
export interface DeepSeekAccountWallet {
  readonly currency: 'CNY' | 'USD'
  readonly balance: string
}

/** Null denotes an unavailable account; a failed query never fabricates display values. */
export type DeepSeekAccountProfileValue = { readonly status: 'ready'; readonly value: DeepSeekAccountProfile }
  | { readonly status: 'failed' } | null
/** Normal and bonus wallets have an independent query outcome from the profile. */
export type DeepSeekAccountBalanceValue = {
  readonly status: 'ready'
  readonly value: readonly DeepSeekAccountWallet[]
  readonly bonusWallets: readonly DeepSeekAccountWallet[]
} | { readonly status: 'failed' } | null

/** Presentation, action click, or explicit dismissal, independent of backend consumption. */
export type DeepSeekAccountNotificationEvent = 'displayed' | 'cta_clicked' | 'dismissed'

/** Supported internal action for one localized account notification. */
export interface DeepSeekAccountNotificationAction {
  readonly label: string
  readonly style: 'primary' | 'secondary'
  readonly target: { readonly type: 'app_route'; readonly name: 'account' } | { readonly type: 'dismiss' }
}

/** Normalized localized content; actions never carry an external destination. */
export interface DeepSeekAccountNotification {
  readonly id: DeepSeekAccountNotificationId
  readonly createdAt: string
  readonly displayUntil: string | null
  readonly title: string
  readonly body: string
  readonly actions: readonly DeepSeekAccountNotificationAction[]
  readonly data?: JsonValue
}

/** Ordered unconsumed notifications and the Host-validated browser polling delay. */
export interface DeepSeekAccountNotificationBatch {
  readonly nextPollAfterSeconds: number
  readonly notifications: readonly DeepSeekAccountNotification[]
}

/** Optional native client operations; the legacy Node API does not implement these methods. */
export interface DeepSeekAccountClient {
  /** Read the current account's masked display identity.
   * @param request - current authorization account and UI identity.
   * @param signal - cancellation for this request and its account lifetime.
   * @returns ready, failed, or unavailable without exposing credentials.
   */
  profile(request: DeepSeekAccountRequest, signal?: AbortSignal): Promise<RpcResponse<DeepSeekAccountProfileValue>>
  /** Read normal and bonus wallets without converting decimal strings.
   * @param request - current authorization account and UI identity.
   * @param signal - cancellation for this request and its account lifetime.
   * @returns ready, failed, or unavailable, independently of profile retrieval.
   */
  balance(request: DeepSeekAccountRequest, signal?: AbortSignal): Promise<RpcResponse<DeepSeekAccountBalanceValue>>
  /** Read supported notifications in server order.
   * @param request - current authorization account and UI identity.
   * @param signal - cancellation for this request and its account lifetime.
   * @returns the normalized polling batch, or null when unavailable.
   */
  notifications(request: DeepSeekAccountRequest, signal?: AbortSignal): Promise<RpcResponse<DeepSeekAccountNotificationBatch | null>>
  /** Read localized content without consuming a notification.
   * @param request - owning account, notification identity, and UI identity.
   * @param signal - cancellation for this request and its account lifetime.
   * @returns matching normalized content, or null when unavailable.
   */
  notificationContent(
    request: DeepSeekAccountRequest & { readonly id: string }, signal?: AbortSignal,
  ): Promise<RpcResponse<DeepSeekAccountNotification | null>>
  /** Record an interaction without deciding whether the browser closes its card.
   * @param request - owning account, notification, interaction, and UI identity.
   * @param signal - cancellation for this request and its account lifetime.
   * @returns whether the Host accepted the interaction.
   */
  notificationEvent(
    request: DeepSeekAccountRequest & { readonly id: string; readonly event: DeepSeekAccountNotificationEvent }, signal?: AbortSignal,
  ): Promise<RpcResponse<boolean>>
}
