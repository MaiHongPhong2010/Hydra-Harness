/** Completed-answer Action Card frame driven solely by the Host projection. */
import { useCallback, useId, useMemo, useState } from 'react'
import { Button } from '@hydraharness/harness-client-ui-primitives'
import type { InjectFace, PropsLocale, PropsRenderSlots, PropsRuntime } from '@hydraharness/harness-client-ui-slots'
import type { ActionCardProposal, ActionCardTailInjected, ActionCardView } from './types.ts'
import { ActionCardFallback } from './Fallback.tsx'
import css from './Card.module.css'

const WIDE_GRAPHEME = /^[\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}\p{Script=Hangul}　-〿＀-｠￠-￦]/u
const FOLD_WIDTH = 260

/**
 * Fold long text by grapheme width, preserving the original full text.
 * @param props - text and localized expand/collapse labels.
 * @returns text and an accessible fold control when the preview omits content.
 */
export function FoldedText({ text, expandLabel, collapseLabel }: { text: string; expandLabel: string; collapseLabel: string }) {
  const id = useId()
  const [expanded, setExpanded] = useState(false)
  const preview = useMemo(() => {
    const compact = text.replace(/\s+/gu, ' ').trim()
    const characters = Array.from(new Intl.Segmenter(undefined, { granularity: 'grapheme' }).segment(compact), part => part.segment)
    let width = 0
    for (const [index, character] of characters.entries()) {
      width += WIDE_GRAPHEME.test(character) ? 2 : 1
      if (width > FOLD_WIDTH) return `${characters.slice(0, index).join('').trimEnd()}…`
    }
    return undefined
  }, [text])
  return <>
    <p id={id} className={css.text}>{expanded || preview === undefined ? text : preview}</p>
    {preview !== undefined && <Button variant="ghost" size="sm" className={css.toggle}
      aria-expanded={expanded} aria-controls={id} onClick={() => { setExpanded(value => !value) }}>
      {expanded ? collapseLabel : expandLabel}
    </Button>}
  </>
}

/**
 * Choose one proposal for the turn using the pinned lowest-card-id rule.
 * @param view - authoritative projection, absent when the feature is not composed.
 * @param turn - owning turn number.
 * @returns matching proposal or undefined.
 */
export function proposalOf(view: ActionCardView | undefined, turn: number): ActionCardProposal | undefined {
  let found: ActionCardProposal | undefined
  for (const proposal of Object.values(view?.proposals ?? {})) {
    if (proposal.turn === turn && (found === undefined || proposal.cardId < found.cardId)) found = proposal
  }
  return found
}

type TailProps = PropsRuntime<'conversation.chat.actionCards'> & PropsLocale<'actionCards'>
  & PropsRenderSlots<'conversation.chat.actionCards.body'> & InjectFace<ActionCardTailInjected>

/**
 * Show one projected card after a completed answer, alongside other turn extensions.
 * @param props - current Turn, projection reader, kind renderer, and scoped action.
 * @returns the card or null until the turn closes with answer text.
 */
export function ActionCardTail({ turn, useProjection, renderSlot, act, t }: TailProps) {
  const view = useProjection('actionCards')
  const proposal = proposalOf(view, turn.turn)
  const send = useCallback((verb: string, payload?: Readonly<Record<string, unknown>>) =>
    proposal === undefined ? Promise.resolve(undefined) : act(proposal.cardId, proposal.action, verb, payload), [act, proposal])
  if (proposal === undefined || turn.end === undefined || turn.data.get('turn-tail')?.closing == null) return null
  const decision = view !== undefined && Object.hasOwn(view.decisions, proposal.cardId) ? view.decisions[proposal.cardId] : undefined
  const fallbackLabels = { dismiss: t('dismiss'), dismissed: t('dismissed'), unavailable: t('unavailable'), transport: t('transport') }
  return <section className={css.card} aria-label={proposal.title} data-action-card={proposal.cardId} data-action={proposal.action}>
    <strong className={css.title}>{proposal.title}</strong>
    <FoldedText text={proposal.brief} expandLabel={t('expandBrief')} collapseLabel={t('collapseBrief')} />
    {renderSlot('conversation.chat.actionCards.body', { proposal, decision, act: send, fallbackLabels }, {
      entryKey: proposal.action,
      fallback: <ActionCardFallback decision={decision} act={send} labels={fallbackLabels} />,
    })}
  </section>
}
