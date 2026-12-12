/** Client validation for the native DeepSeek account projection. */

import { z } from 'zod'
import type { Wire } from './rpc.schema.ts'
import type {
  DeepSeekAccountBalanceValue, DeepSeekAccountNotification, DeepSeekAccountNotificationBatch,
  DeepSeekAccountNotificationId, DeepSeekAccountProfileValue, DeepSeekAccountUserId,
} from './deepseek-account.ts'

const userIdSchema = z.string() as unknown as z.ZodType<DeepSeekAccountUserId>
const notificationIdSchema = z.string() as unknown as z.ZodType<DeepSeekAccountNotificationId>
const profileSchema = z.object({
  id: userIdSchema.nullable(), name: z.string().nullable(), contact: z.string().nullable(),
  avatarUrl: z.string().nullable().optional(),
})
const walletSchema = z.object({ currency: z.enum(['CNY', 'USD']), balance: z.string() })

/** Independent profile outcome; null means this authorization account is unavailable. */
export const deepSeekAccountProfileValueSchema = z.union([
  z.object({ status: z.literal('ready'), value: profileSchema }), z.object({ status: z.literal('failed') }),
]).nullable() satisfies z.ZodType<Wire<DeepSeekAccountProfileValue>>

/** Independent normal and bonus wallet outcome with precision-preserving strings. */
export const deepSeekAccountBalanceValueSchema = z.union([
  z.object({ status: z.literal('ready'), value: z.array(walletSchema), bonusWallets: z.array(walletSchema) }),
  z.object({ status: z.literal('failed') }),
]).nullable() satisfies z.ZodType<Wire<DeepSeekAccountBalanceValue>>

/** Normalized supported actions and localized notification text. */
export const deepSeekAccountNotificationSchema = z.object({
  id: notificationIdSchema, createdAt: z.iso.datetime({ offset: true }), displayUntil: z.iso.datetime({ offset: true }).nullable(),
  title: z.string(), body: z.string(),
  actions: z.array(z.object({ label: z.string(), style: z.enum(['primary', 'secondary']), target: z.discriminatedUnion('type', [
    z.object({ type: z.literal('app_route'), name: z.literal('account') }), z.object({ type: z.literal('dismiss') }),
  ]) })), data: z.json().optional(),
}) satisfies z.ZodType<Wire<DeepSeekAccountNotification>>

/** Polling delay remains within the browser timer range. */
export const deepSeekAccountNotificationsValueSchema = z.object({
  nextPollAfterSeconds: z.number().positive().max(2_147_483_647 / 1_000), notifications: z.array(deepSeekAccountNotificationSchema),
}).nullable() satisfies z.ZodType<Wire<DeepSeekAccountNotificationBatch | null>>
