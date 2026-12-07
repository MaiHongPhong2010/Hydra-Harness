/** Matcher-group execution and optional-plugin leases shared by hook dialects. @module */
import type OptionalPluginPolicy from '@hydraharness/harness-optional-plugins'
import { matchesMatcher } from './matcher.ts'
import { mergeHookOutputs, type MergedHookOutcome } from './merge.ts'
import type { CommandHook, HookOutput, MatcherGroup, MatcherMode } from './types.ts'

type Policy = Pick<OptionalPluginPolicy, 'enabled' | 'acquire'>

/**
 * Run matching hooks sequentially while optional work remains admitted.
 * @param groups - configured matcher groups in execution order.
 * @param query - event value selected by each matcher.
 * @param mode - owning dialect's matcher rules.
 * @param signal - hook-point cancellation, including bridge disposal.
 * @param policy - current optional-plugin policy, absent when that capability is not installed.
 * @param invoke - dialect-owned command execution and invocation/result recording.
 * @returns merged outcomes of completed commands, including when admission stops early.
 */
export async function runHookGroups(
  groups: readonly MatcherGroup[], query: string, mode: MatcherMode, signal: AbortSignal,
  policy: () => Policy | undefined,
  invoke: (hook: CommandHook, matcher: string | undefined) => Promise<HookOutput>,
): Promise<MergedHookOutcome> {
  const outputs: HookOutput[] = []
  for (const group of groups) {
    if (!matchesMatcher(group.matcher, query, mode)) continue
    for (const hook of group.hooks) {
      if (signal.aborted || policy()?.enabled === false) return mergeHookOutputs(outputs)
      const release = policy()?.acquire()
      try {
        outputs.push(await invoke(hook, group.matcher))
      } finally { release?.() }
    }
  }
  return mergeHookOutputs(outputs)
}
