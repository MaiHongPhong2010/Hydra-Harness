/** Native Schedule HTTP values used by the browser adapter. */
export type TimingKind = 'after' | 'at' | 'every' | 'daily' | 'weekly' | 'cron' | 'rrule'

/** Delivery destination selected independently from the managing conversation. */
export type Target = { kind: 'session'; sessionId: string }
  | { kind: 'new_once' | 'new'; create?: { cwd?: string; agentPreset?: string }; sessionId?: string }

/** Flattened authoritative Host catalog item. */
export interface Task {
  id: string
  title: string
  prompt: string
  kind: TimingKind
  scheduledAt: string
  target: Target
  status: 'active' | 'paused' | 'ended'
  updatedAt?: string
  executionActive?: boolean
  deliveryFloorEndsAt?: string
  afterSeconds?: number
  everySeconds?: number
  time?: string
  timeZone?: string
  weekdays?: number[]
  expression?: string
  rrule?: string
  lastDelivery?: { targetSessionId?: string }
}

/** Typed timing submitted to the Host for final recurrence validation. */
export type Timing = { kind: 'after'; after_seconds: number }
  | { kind: 'at'; at: string }
  | { kind: 'every'; every_seconds: number }
  | { kind: 'daily'; daily: { time: string; time_zone: string } }
  | { kind: 'weekly'; weekly: { time: string; time_zone: string; weekdays: number[] } }
  | { kind: 'cron'; cron: { expression: string; time_zone: string } }
  | { kind: 'rrule'; rrule: string }

/** Editable task groups; the baseline stays fixed until save, discard, or explicit review. */
export interface Draft {
  baseline: Task | null
  title: string
  prompt: string
  kind: TimingKind
  seconds: string
  at: string
  time: string
  zone: string
  weekdays: number[]
  expression: string
  rule: string
  destination: Target['kind']
  sessionId: string
  cwd: string
  preset: string
}

/** One saved inbox-delivery record, distinct from an Agent execution result. */
export interface Delivery {
  scheduledAt: string
  deliveredAt: string
  messageId: string
  prompt?: string
  targetSessionId: string
}
