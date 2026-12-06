import { BODY_COLORS, SKIES } from './palette'

/** A Waftling: Waft's own character face, described by its parts. */
export const BODIES = ['puff', 'bean', 'drop', 'blob', 'mochi'] as const
export const EYES = ['dot', 'sparkle', 'happy', 'sleepy', 'wink'] as const
export const MOUTHS = ['smile', 'open', 'cat', 'o', 'grin'] as const
export const EXTRAS = [
	'none',
	'sprout',
	'seed',
	'beanie',
	'crown',
	'flower',
	'headphones',
	'glasses',
] as const
export const STYLES = ['flat', '3d'] as const
export const FEELS = ['calm', 'smooth', 'bouncy'] as const
export const ENERGIES = ['still', 'lively', 'playful'] as const
export const MOODS = [
	'none',
	'happy',
	'excited',
	'love',
	'surprised',
	'sleepy',
] as const

export type BodyColor = keyof typeof BODY_COLORS
export type Sky = keyof typeof SKIES
export type Mood = (typeof MOODS)[number]

export type Recipe = {
	body: (typeof BODIES)[number]
	color: BodyColor
	eyes: (typeof EYES)[number]
	mouth: (typeof MOUTHS)[number]
	extra: (typeof EXTRAS)[number]
	cheeks: boolean
	sky: Sky
	style: (typeof STYLES)[number]
	/** How it eases: the spring every move uses. */
	feel: (typeof FEELS)[number]
	/** How much it moves on its own while idle. */
	energy: (typeof ENERGIES)[number]
	/** Act out what Waft is doing: a file arriving, a contact nearby. */
	reactions: boolean
}

export const COLOR_NAMES = Object.keys(BODY_COLORS) as BodyColor[]
export const SKY_NAMES = Object.keys(SKIES) as Sky[]

export const DEFAULT_RECIPE: Recipe = {
	body: 'puff',
	color: 'peach',
	eyes: 'dot',
	mouth: 'smile',
	extra: 'sprout',
	cheeks: true,
	sky: 'lilac',
	style: 'flat',
	feel: 'bouncy',
	energy: 'lively',
	reactions: true,
}

/** Ready-made characters: most people start from one and tweak it. */
export const PRESETS: Recipe[] = [
	DEFAULT_RECIPE,
	{
		...DEFAULT_RECIPE,
		body: 'drop',
		color: 'mint',
		eyes: 'sparkle',
		mouth: 'open',
		extra: 'seed',
		sky: 'lagoon',
	},
	{
		...DEFAULT_RECIPE,
		body: 'bean',
		color: 'lemon',
		eyes: 'happy',
		mouth: 'cat',
		extra: 'headphones',
		sky: 'meadow',
	},
	{
		...DEFAULT_RECIPE,
		body: 'mochi',
		color: 'peri',
		eyes: 'sleepy',
		mouth: 'o',
		extra: 'beanie',
		sky: 'night',
		feel: 'calm',
	},
	{
		...DEFAULT_RECIPE,
		body: 'blob',
		color: 'rose',
		eyes: 'wink',
		mouth: 'grin',
		extra: 'crown',
		sky: 'peri',
	},
	{
		...DEFAULT_RECIPE,
		body: 'puff',
		color: 'snow',
		eyes: 'sparkle',
		mouth: 'cat',
		extra: 'flower',
		sky: 'glacier',
		feel: 'smooth',
	},
	{
		...DEFAULT_RECIPE,
		body: 'bean',
		color: 'coal',
		eyes: 'dot',
		mouth: 'smile',
		extra: 'glasses',
		sky: 'ember',
		feel: 'smooth',
	},
	{
		...DEFAULT_RECIPE,
		body: 'drop',
		color: 'lilac',
		eyes: 'dot',
		mouth: 'open',
		extra: 'sprout',
		sky: 'dawn',
	},
]

const pick = <T>(list: readonly T[], r: () => number) =>
	list[Math.floor(r() * list.length)]

/** A new random character that keeps the motion settings of `base`. */
export function shuffled(base: Recipe, r: () => number = Math.random): Recipe {
	return {
		...base,
		body: pick(BODIES, r),
		color: pick(COLOR_NAMES, r),
		eyes: pick(EYES, r),
		mouth: pick(MOUTHS, r),
		extra: pick(EXTRAS, r),
		cheeks: r() > 0.2,
		sky: pick(SKY_NAMES, r),
	}
}

/** The saved form (Settings.face). */
export const serialize = (r: Recipe) => JSON.stringify({ v: 1, ...r })

/** Reads a saved recipe; unknown or missing parts fall back to the default. `null` if it isn't one. */
export function parseRecipe(text: string | null | undefined): Recipe | null {
	if (!text) return null
	let raw: unknown
	try {
		raw = JSON.parse(text)
	} catch {
		return null
	}
	if (!raw || typeof raw !== 'object' || (raw as { v?: unknown }).v !== 1)
		return null
	const o = raw as Record<string, unknown>
	const one = <T extends string>(list: readonly T[], key: keyof Recipe): T =>
		list.includes(o[key] as T) ? (o[key] as T) : (DEFAULT_RECIPE[key] as T)
	return {
		body: one(BODIES, 'body'),
		color: one(COLOR_NAMES, 'color'),
		eyes: one(EYES, 'eyes'),
		mouth: one(MOUTHS, 'mouth'),
		extra: one(EXTRAS, 'extra'),
		cheeks: typeof o.cheeks === 'boolean' ? o.cheeks : true,
		sky: one(SKY_NAMES, 'sky'),
		style: one(STYLES, 'style'),
		feel: one(FEELS, 'feel'),
		energy: one(ENERGIES, 'energy'),
		reactions: typeof o.reactions === 'boolean' ? o.reactions : true,
	}
}
