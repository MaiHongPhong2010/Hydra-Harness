/** Shared Hydra artwork for product branding. */
import clsx from 'clsx'
import { hydraLogoPaths } from './hydra-logo-paths.ts'
import type { IconProps } from './icons/props.ts'
import css from './HydraLogo.module.css'

/**
 * Render the vectorized Hydra artwork with optional pointer-hover motion.
 * @param props.size - Square size in pixels; defaults to 24.
 * @param props.className - Optional layout class.
 * @returns Decorative SVG artwork. Reduced-motion users receive the still mark.
 */
export function HydraLogo({ size = 24, className }: IconProps) {
  return (
    <svg
      width={size}
      height={size}
      className={clsx(css.mark, className)}
      viewBox="0 0 256 256"
      fill="none"
      aria-hidden="true"
    >
      <g className={css.artwork}>
        {hydraLogoPaths.map(({ fill, d }) => <path key={fill} fill={fill} d={d} />)}
      </g>
    </svg>
  )
}
