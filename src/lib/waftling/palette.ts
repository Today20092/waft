// Every colour a Waftling can wear. They are drawn into SVG, WebGL and a
// canvas, not themed, so they live here instead of tokens.css (see
// src/styles/tokens.test.ts).

export const BODY_COLORS = {
	peach: '#ffb38a',
	mint: '#7ee0c3',
	sky: '#8cc8ff',
	lilac: '#c4a8ff',
	lemon: '#ffe27a',
	rose: '#ff9ec0',
	peri: '#9aa0ff',
	snow: '#f2f3ff',
	moss: '#a7d870',
	coal: '#4a4f7a',
} as const

/** Background skies: a base colour and three drifting glows. */
export const SKIES = {
	peri: ['#3a3fae', '#8d93f5', '#5fd3bf', '#c7c3ff'],
	dawn: ['#f2766a', '#ffc29e', '#ff6a95', '#ffe2b8'],
	lagoon: ['#1d72c9', '#43e1c8', '#3aa7f5', '#a6f7e7'],
	lilac: ['#7f60e6', '#f3a6d8', '#c3a6ff', '#ffd1ec'],
	meadow: ['#13915f', '#b5ec4a', '#34d399', '#fde68a'],
	ember: ['#d93a3f', '#facc15', '#fb7185', '#ff8a1f'],
	glacier: ['#6aa6ef', '#e3f4ff', '#c7d2fe', '#9fdcff'],
	night: ['#0f0c3d', '#4338ca', '#7c3aed', '#1e3a8a'],
} as const

/** Fixed colours of the parts: eyes, cheeks, leaves, hats. */
export const INK = {
	eye: '#1f2244',
	eyeOnDark: '#ffffff',
	white: '#ffffff',
	shade: '#1a0f4a',
	deep: '#3a2a6a',
	ground: '#0a0b2a',
	cheek: '#ff6fa3',
	tongue: '#ff7a9a',
	mouth: '#3a1630',
	iris: '#6b5cff',
	heart: '#ff4f7b',
	spark: '#ffe27a',
	stem: '#2f9d5c',
	leaf: '#56cf86',
	leafLight: '#7ee6a0',
	beanie: '#ff6b6b',
	beanieRib: '#e5525c',
	beanieBand: '#e04f5f',
	gold: '#ffd23f',
	goldEdge: '#e8a400',
	gem: '#ff5c8a',
	gemAlt: '#5fd3bf',
	petal: '#ff8fb8',
	headband: '#2b2f5e',
	cup: '#ff6b8a',
	seedHusk: '#8a6a4a',
	hemiGround: '#8f86ff',
	keyLight: '#fff4e8',
	rimLight: '#bfe9ff',
	fillLight: '#ffd6f0',
} as const

/** Mix `hex` toward `to` by `t` (0–1). */
export function mix(hex: string, t: number, to: string = INK.white): string {
	const parse = (h: string) =>
		[1, 3, 5].map((i) => Number.parseInt(h.slice(i, i + 2), 16))
	const a = parse(hex)
	const b = parse(to)
	return `#${a
		.map((v, i) =>
			Math.round(v + (b[i] - v) * t)
				.toString(16)
				.padStart(2, '0')
		)
		.join('')}`
}
