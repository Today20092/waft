import { luminance } from '@/lib/accent'
import { PHOTO_SIZE } from '@/lib/photo'
import { DEFAULT_RECIPE, type Recipe, shuffled } from '@/lib/waftling/recipe'

/** What sits behind a face. Drawn on a canvas, so colours are real values, not classes. */
export type Background = { id: string } & (
	| { kind: 'solid'; colors: [string] }
	| { kind: 'gradient'; colors: [string, string] }
	| { kind: 'pattern'; colors: [string]; pattern: 'dots' | 'stripes' | 'rings' }
)

export type FaceContent =
	| { kind: 'emoji'; url: string }
	| { kind: 'initials'; text: string }
	/** A Phosphor icon's markup, drawn in the background's ink. */
	| { kind: 'icon'; name: string; svg: string }

/** A device's default face until its user picks one: a still Waftling drawn
 * from its id, so every screen shows the same character for it without saving
 * or sending anything. */
export function recipeFor(seed: string): Recipe {
	// mulberry32: a tiny seeded random, so one id always rolls the same parts.
	let a = hashOf(seed)
	const r = () => {
		a = (a + 0x6d2b79f5) | 0
		let t = Math.imul(a ^ (a >>> 15), 1 | a)
		t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t
		return ((t ^ (t >>> 14)) >>> 0) / 4294967296
	}
	return shuffled(DEFAULT_RECIPE, r)
}

export const BACKGROUNDS: Background[] = [
	...[
		'#fecdd3',
		'#fed7aa',
		'#fde68a',
		'#d9f99d',
		'#a7f3d0',
		'#99f6e4',
		'#bae6fd',
		'#c7d2fe',
		'#ddd6fe',
		'#f5d0fe',
		'#e7e5e4',
		'#1e293b',
	].map(
		(c, i): Background => ({ id: `solid-${i}`, kind: 'solid', colors: [c] })
	),
	...(
		[
			['#6f7cf7', '#4fd1b8'],
			['#fda4af', '#fcd34d'],
			['#93c5fd', '#a7f3d0'],
			['#c4b5fd', '#f9a8d4'],
			['#bef264', '#67e8f9'],
			['#4338ca', '#0f172a'],
		] as [string, string][]
	).map(
		(colors, i): Background => ({
			id: `gradient-${i}`,
			kind: 'gradient',
			colors,
		})
	),
	{ id: 'dots', kind: 'pattern', colors: ['#bae6fd'], pattern: 'dots' },
	{ id: 'stripes', kind: 'pattern', colors: ['#fde68a'], pattern: 'stripes' },
	{ id: 'rings', kind: 'pattern', colors: ['#ddd6fe'], pattern: 'rings' },
]

/** A device's own solid until its user picks one: the first ten solids are
 * ContactFace's fills in the same order, so the picker opens on the colour its
 * pattern already shows. */
export const backgroundFor = (seed: string) => BACKGROUNDS[hashOf(seed) % 10]

/** Dark text on light backgrounds, white on dark ones. */
export const inkFor = (bg: Background) =>
	bg.colors.reduce((s, c) => s + luminance(c), 0) / bg.colors.length > 0.18
		? '#1b1f3b'
		: '#ffffff'

function paint(ctx: CanvasRenderingContext2D, size: number, bg: Background) {
	if (bg.kind === 'gradient') {
		const g = ctx.createLinearGradient(0, 0, size, size)
		g.addColorStop(0, bg.colors[0])
		g.addColorStop(1, bg.colors[1])
		ctx.fillStyle = g
	} else ctx.fillStyle = bg.colors[0]
	ctx.fillRect(0, 0, size, size)
	if (bg.kind !== 'pattern') return
	ctx.fillStyle = ctx.strokeStyle = 'rgba(255,255,255,0.55)'
	const step = size / 8
	if (bg.pattern === 'dots') {
		for (let y = step / 2; y < size; y += step)
			for (let x = step / 2; x < size; x += step) {
				ctx.beginPath()
				ctx.arc(x, y, step * 0.14, 0, Math.PI * 2)
				ctx.fill()
			}
	} else if (bg.pattern === 'stripes') {
		ctx.lineWidth = step * 0.35
		for (let d = -size; d < size * 2; d += step) {
			ctx.beginPath()
			ctx.moveTo(d, 0)
			ctx.lineTo(d - size, size)
			ctx.stroke()
		}
	} else {
		ctx.lineWidth = step * 0.2
		for (let r = step; r < size; r += step) {
			ctx.beginPath()
			ctx.arc(size / 2, size / 2, r, 0, Math.PI * 2)
			ctx.stroke()
		}
	}
}

const images = new Map<string, Promise<HTMLImageElement>>()
function load(url: string) {
	let image = images.get(url)
	if (!image) {
		const img = new Image()
		img.src = url
		// A failed load is forgotten, so the next try fetches again.
		image = img.decode().then(
			() => img,
			(e) => {
				images.delete(url)
				throw e
			}
		)
		images.set(url, image)
	}
	return image
}

/** A face (emoji, icon or initials) on its background, as a JPEG data URL small enough to send to contacts. */
export async function renderFace(
	content: FaceContent | null,
	bg: Background,
	size = PHOTO_SIZE
): Promise<string> {
	const canvas = document.createElement('canvas')
	canvas.width = canvas.height = size
	const ctx = canvas.getContext('2d')
	if (!ctx) throw new Error("This browser can't edit images.")
	paint(ctx, size, bg)
	if (content?.kind === 'emoji' || content?.kind === 'icon') {
		const side = size * (content.kind === 'icon' ? 0.56 : 0.62)
		const url =
			content.kind === 'emoji'
				? content.url
				: `data:image/svg+xml;utf8,${encodeURIComponent(
						content.svg.replaceAll('currentColor', inkFor(bg))
					)}`
		ctx.drawImage(
			await load(url),
			(size - side) / 2,
			(size - side) / 2,
			side,
			side
		)
	} else if (content?.kind === 'initials') {
		const font = getComputedStyle(document.body).fontFamily
		ctx.fillStyle = inkFor(bg)
		ctx.font = `600 ${size * 0.36}px ${font}`
		ctx.textAlign = 'center'
		ctx.textBaseline = 'middle'
		ctx.fillText(content.text, size / 2, size * 0.53)
	}
	return canvas.toDataURL('image/jpeg', 0.9)
}

/** Up to two initials from a name. */
export const initialsOf = (name: string) =>
	name
		.split(/\s+/)
		.map((w) => [...w][0] ?? '')
		.slice(0, 2)
		.join('')
		.toUpperCase()

/** A stable index for a name or id (FNV-1a), so a face without a photo keeps its colour. */
export function hashOf(text: string): number {
	let h = 0x811c9dc5
	for (const c of text) h = Math.imul(h ^ c.codePointAt(0)!, 0x01000193)
	return h >>> 0
}
