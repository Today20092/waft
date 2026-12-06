import { PHOTO_SIZE } from '@/lib/photo'
import { flatSVG } from './flat'
import { SKIES } from './palette'
import type { Recipe } from './recipe'

/** Paints a sky as it looks at rest: its base and three soft glows. */
export function paintSky(
	ctx: CanvasRenderingContext2D,
	size: number,
	sky: Recipe['sky']
) {
	const [base, ...glows] = SKIES[sky]
	ctx.fillStyle = base
	ctx.fillRect(0, 0, size, size)
	const spots = [
		[0.15, 0.12],
		[0.88, 0.42],
		[0.52, 0.98],
	]
	glows.forEach((c, i) => {
		const [x, y] = spots[i]
		const g = ctx.createRadialGradient(
			x * size,
			y * size,
			0,
			x * size,
			y * size,
			size * 0.48
		)
		g.addColorStop(0, c)
		g.addColorStop(1, `${c}00`)
		ctx.fillStyle = g
		ctx.fillRect(0, 0, size, size)
	})
}

function svgImage(svg: string): Promise<HTMLImageElement> {
	const img = new Image()
	img.src = `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`
	return img.decode().then(() => img)
}

/**
 * The picture contacts see: the Waftling at rest on its sky, as a JPEG data
 * URL. Peers get pictures, so older versions show the face too.
 */
export async function recipePicture(
	r: Recipe,
	size = PHOTO_SIZE
): Promise<string> {
	const canvas = document.createElement('canvas')
	canvas.width = canvas.height = size
	const ctx = canvas.getContext('2d')
	if (!ctx) throw new Error("This browser can't edit images.")
	paintSky(ctx, size, r.sky)
	// Framed like the live face: a little low, so the extra on top shows.
	if (r.style === '3d') {
		const { toyPicture } = await import('./toy3d')
		ctx.drawImage(toyPicture(r, size), 0, 0)
	} else {
		const img = await svgImage(flatSVG(r))
		const side = size * 0.96
		ctx.drawImage(img, (size - side) / 2, size * 0.12, side, side)
	}
	return canvas.toDataURL('image/jpeg', 0.9)
}
