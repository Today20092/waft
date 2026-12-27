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
	/** Digits and letters that change in place: over in about 0.2s, no overshoot. */
	tick: { type: 'spring', stiffness: 280, damping: 18, mass: 0.3 },
} satisfies Record<string, Transition>

/**
 * Fades. Opacity and colour must not overshoot, so they take a curve, not a
 * spring. The same two durations are `--fade-fast` and `--fade-slow` in
 * `src/index.css` for CSS transitions; `motion.test.ts` keeps them equal.
 */
export const fade = {
	/** Small swaps: an icon, a status line. */
	fast: { duration: 0.15, ease: 'easeOut' },
	/** Large ones: an overlay, a whole section. */
	slow: { duration: 0.25, ease: 'easeOut' },
} satisfies Record<string, Transition>

/**
 * A row's turn in a list that cascades in: the default spring, each row a
 * beat after the one above, capped so a long list doesn't keep people waiting.
 * A transition that sets only `delay` drops the app's default spring.
 */
export const cascade = (index: number): Transition => ({
	...spring.snappy,
	delay: Math.min(index, 8) * 0.03,
})
