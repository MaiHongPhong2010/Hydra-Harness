/** Literal user quote presentation; Markdown and reference syntax remain text. */
import { HoverCard } from '@hydraharness/harness-client-ui-primitives'
import css from './MessageItem.module.css'

/**
 * Render a decoded quote without HTML, links, or session-reference decoration.
 * @param props - literal excerpt decoded from the original user message.
 * @returns an ellipsized excerpt and its selectable full-text hover card.
 */
export function QuotedUserText({ text }: { readonly text: string }) {
  return <blockquote className={css.quoteContainer} data-message-quote>
    <HoverCard inline fitContent openDelayMs={0}
      anchor={<span className={css.quote} data-quote-preview>
        <span className={css.quoteMarker} aria-hidden>
          <svg width={16} height={16} viewBox="0 0 16 16" fill="none" aria-hidden>
            <g transform="translate(6.8 2.4)">
              <path d="M2.8125 0.583008L3.2002 1.16602C2.43912 1.6713 1.88491 2.41238 1.60547 3.25684H2.98926V6.70605H0V4.52148C1.96593e-05 2.70313 0.9109 1.00575 2.42578 0L2.8125 0.583008Z" fill="currentColor" />
              <path d="M7.50781 0.583008L7.89551 1.16602C7.13443 1.6713 6.58022 2.41238 6.30078 3.25684H7.68457V6.70605H4.69531V4.52148C4.69533 2.70313 5.60621 1.00575 7.12109 0L7.50781 0.583008Z" fill="currentColor" />
            </g>
          </svg>
        </span>
        <span className={css.quoteText} data-quote-preview-text>{text}</span>
      </span>}
      content={<span className={css.quotePopover} data-quote-popover aria-hidden="true">{text}</span>} />
  </blockquote>
}
