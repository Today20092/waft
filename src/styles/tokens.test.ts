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
// `//` after a colon or letter is a URL, and a `* ` line holding `{` is a CSS rule, not JSDoc.
const COMMENT = /\/\*.*?\*\/|(?<![:\w])\/\/.*$|^\s*\*\s(?!.*\{).*$/g

function rawColours(source: string): string[] {
	return source.split('\n').flatMap((line, i) => {
		const code = line.replace(COMMENT, '')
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
