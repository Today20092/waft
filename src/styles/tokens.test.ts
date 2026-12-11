import { readdirSync, readFileSync } from 'node:fs'
import { extname, join } from 'node:path'
import { describe, expect, it } from 'vitest'

// Colours change in one place: src/styles/tokens.css, shared by the app and usewaft.app.
// Everything else names a token (var(--primary), text-muted-foreground) or mixes tokens
// with color-mix(), so the two can't drift apart.
const TOKENS = 'src/styles/tokens.css'
const ROOTS = ['src', 'site/src']
const EXTENSIONS = new Set(['.ts', '.tsx', '.css', '.astro', '.html'])

// Files that must hold literal colours, each with the reason. Keep this list short.
const ALLOWED: Record<string, string> = {
	'src/lib/accent.ts':
		'Accent presets the user picks: JS checks their contrast and writes them to --user-accent.',
	'src/lib/faces.ts':
		'Face backgrounds painted onto a canvas: a palette of user choices, not the theme.',
	'src/lib/waftling/palette.ts':
		'Waftling body, sky and part colours drawn into SVG, WebGL and a canvas: user choices, not the theme.',
	'site/src/layouts/BaseLayout.astro':
		'<meta name="theme-color"> cannot read CSS variables; keep it equal to --background.',
	'src/core/bindings.ts': 'Generated from Rust.',
}

// #rgb, #rgba, #rrggbb, #rrggbbaa, and colour functions given literal numbers.
// Relative colours (oklch(from var(--x) …)) and color-mix() of tokens stay allowed.
const LITERAL =
	/(?<![\w&/-]|href=["'])#(?:[0-9a-f]{8}|[0-9a-f]{6}|[0-9a-f]{3,4})\b|\b(?:rgba?|hsla?|oklch|oklab|lab|lch|hwb)\(\s*[\d.]/gi
// Named colours where CSS takes a colour: inside color-mix(), or as a colour property's value.
const NAMED_COLOUR =
	/(?:color-mix\([^;]*?|(?<![\w-])(?:color|background(?:-color)?|fill|stroke|border(?:-\w+)*|outline(?:-color)?|box-shadow|text-shadow)\s*:[^;]*?)(?<![\w-])(?:black|white|red|green|blue|yellow|orange|purple|pink|gr[ae]y|silver|navy|teal|cyan|magenta|lime|maroon|olive|aqua|fuchsia)(?![\w-])/gi

function files(dir: string): string[] {
	return readdirSync(dir, { withFileTypes: true }).flatMap((entry) => {
		const path = join(dir, entry.name).replaceAll('\\', '/')
		if (entry.isDirectory()) return files(path)
		const isTest = /\.test\.tsx?$/.test(entry.name)
		return EXTENSIONS.has(extname(entry.name)) && !isTest ? [path] : []
	})
}

// Comments can name issues (#128), which read like hex colours; colours in comments paint nothing.
// `//` after a colon or letter is a URL, `/*` after a letter is a file type (image/*), and a `* ` line
// holding `{` is a CSS rule, not JSDoc.
const BLOCK_COMMENT = /(?<!\w)\/\*[\s\S]*?\*\//g
const COMMENT = /(?<![:\w])\/\/.*$|^\s*\*\s(?!.*\{).*$/g

// Issues named in prose outside comments: "(#481)", "fixes #481".
const ISSUE =
	/(?<=\s)\(#\d{3,4}\)|\b(?:see|fix(?:e[sd])?|close[sd]?|issue|PR)\s+#\d{3,4}\b/gi

function rawColours(source: string): string[] {
	// Blanked, not cut, so line numbers stay right.
	const open = source.replace(BLOCK_COMMENT, (comment) =>
		comment.replace(/[^\n]/g, ' ')
	)
	return open.split('\n').flatMap((line, i) => {
		const code = line.replace(COMMENT, '').replace(ISSUE, '')
		const hits = [
			...(code.match(LITERAL) ?? []),
			...(code.match(NAMED_COLOUR) ?? []),
		]
		return hits.length ? [`${i + 1}: ${hits.join(', ')}`] : []
	})
}

describe('design tokens', () => {
	it('finds literals and leaves token references alone', () => {
		expect(
			rawColours(
				'color: #fff;\nfill: rgb(0 0 0 / 0.5);\n[--c:#a1a1aa]\ncolor-mix(in oklab, var(--x) 30%, black)\nbackground: white;'
			)
		).toHaveLength(5)
		expect(
			rawColours(
				'color: var(--primary);\nhref="#add"\ncolor-mix(in oklab, var(--ink) 8%, transparent)\noklch(from var(--x) l c h)\n<p>Black and white photos</p>'
			)
		).toEqual([])
	})

	it('reads issue numbers in comments as issues, not colours', () => {
		expect(
			rawColours('// see #128\n/* #164 */ x\n * Fixes #128.\n{/* #128 */}')
		).toEqual([])
		expect(
			rawColours(
				'/* Holds a send\n   as #481 asks. */\n<p>Fixes #481 (#482)</p>'
			)
		).toEqual([])
		expect(
			rawColours('/* #481\n */ color: #481;\nlinear-gradient(#481, #fff)')
		).toEqual(['2: #481', '3: #481, #fff'])
		expect(
			rawColours(
				'color: #fff; // #128\n* { color: #000 }\nurl(https://x.dev/a); fill: #abc'
			)
		).toHaveLength(3)
	})

	it('keeps every colour literal in src/styles/tokens.css', () => {
		const offenders = ROOTS.flatMap(files)
			.filter((path) => path !== TOKENS && !(path in ALLOWED))
			.flatMap((path) =>
				rawColours(readFileSync(path, 'utf8')).map((hit) => `${path}:${hit}`)
			)
		expect(
			offenders,
			`Use a token from ${TOKENS} (or color-mix() of tokens) instead`
		).toEqual([])
	})
})

// WCAG contrast of the token pairs, in both themes. Text needs 4.5:1 (AA);
// control outlines need 3:1 (1.4.11). Reads the oklch() values from tokens.css.
type Oklch = [number, number, number]

function theme(css: string, selector: string): Record<string, Oklch> {
	const body = css.split(`${selector} {`)[1]?.split('\n}')[0] ?? ''
	const values = body.matchAll(
		/--([\w-]+):\s*(?:var\(--user-accent(?:-dark)?,\s*)?oklch\(([\d.]+) ([\d.]+) ([\d.]+)\)/g
	)
	return Object.fromEntries(
		[...values].map(([, name, l, c, h]) => [name, [+l, +c, +h] as Oklch])
	)
}

/** WCAG relative luminance of an oklch colour (OKLab → linear sRGB, clamped to the gamut). */
function luminance([L, C, h]: Oklch): number {
	const a = C * Math.cos((h * Math.PI) / 180)
	const b = C * Math.sin((h * Math.PI) / 180)
	const l = (L + 0.3963377774 * a + 0.2158037573 * b) ** 3
	const m = (L - 0.1055613458 * a - 0.0638541728 * b) ** 3
	const s = (L - 0.0894841775 * a - 1.291485548 * b) ** 3
	const [r, g, bl] = [
		4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
		-1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
		-0.0041960863 * l - 0.7034186147 * m + 1.707614701 * s,
	].map((v) => Math.min(1, Math.max(0, v)))
	return 0.2126 * r + 0.7152 * g + 0.0722 * bl
}

function contrast(a: Oklch, b: Oklch): number {
	const [hi, lo] = [luminance(a), luminance(b)].sort((x, y) => y - x)
	return (hi + 0.05) / (lo + 0.05)
}

const TEXT = [
	['foreground', 'background'],
	['foreground', 'card'],
	['muted-foreground', 'background'],
	['muted-foreground', 'card'],
	['muted-foreground', 'muted'],
	['secondary-foreground', 'secondary'],
	['accent-foreground', 'accent'],
	['primary-foreground', 'primary'],
	['destructive-foreground', 'background'],
	['destructive-foreground', 'card'],
	['success-foreground', 'background'],
	['success-foreground', 'card'],
	['info-foreground', 'background'],
	['info-foreground', 'card'],
	['warning-foreground', 'background'],
	['warning-foreground', 'card'],
]
const OUTLINES = [
	['input', 'background'],
	['input', 'card'],
	['ring', 'background'],
	['ring', 'card'],
]

describe('token contrast', () => {
	const css = readFileSync(TOKENS, 'utf8')
	const light = theme(css, ':root')
	const themes = {
		light,
		dark: { ...light, ...theme(css, ':root[data-theme="dark"]') },
	}

	it('checks a known pair', () => {
		expect(contrast([1, 0, 0], [0, 0, 0])).toBeCloseTo(21, 0)
	})

	for (const [name, tokens] of Object.entries(themes)) {
		it(`passes AA for text and 3:1 for control outlines in ${name}`, () => {
			const fails = [
				...TEXT.map(([fg, bg]) => [fg, bg, 4.5] as const),
				...OUTLINES.map(([fg, bg]) => [fg, bg, 3] as const),
			].flatMap(([fg, bg, min]) => {
				const ratio = contrast(tokens[fg], tokens[bg])
				return ratio < min
					? [`${fg} on ${bg}: ${ratio.toFixed(2)} < ${min}`]
					: []
			})
			expect(fails).toEqual([])
		})
	}
})
