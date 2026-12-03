import type { Transition } from 'motion/react'

/**
 * Shared springs, named after SwiftUI's presets (same bounce values: smooth 0,
 * snappy 0.15, bouncy 0.3) but quicker, since these move small UI parts.
 * `visualDuration` is when the motion looks finished; the bounce settles after.
 */
export const spring = {
	/** Sheets, screens, anything large: no overshoot. */
	smooth: { type: 'spring', visualDuration: 0.4, bounce: 0 },
	/** The default: indicators, lists, layout shifts. */
	snappy: { type: 'spring', visualDuration: 0.3, bounce: 0.15 },
	/** Small things that pop in: badges, checks, faces. */
	bouncy: { type: 'spring', visualDuration: 0.35, bounce: 0.3 },
} satisfies Record<string, Transition>
