import { animate, type Rig } from './loop'
import { BODY_COLORS, INK, mix } from './palette'
import { Body, type Particle } from './physics'
import type { Mood, Recipe } from './recipe'

const TAU = Math.PI * 2
const GROUND = 184
const NS = 'http://www.w3.org/2000/svg'

// A body is a polar outline r(θ), so it can wobble as a live curve.
const superellipse = (t: number, a: number, b: number, n: number) =>
	(Math.abs(Math.cos(t) / a) ** n + Math.abs(Math.sin(t) / b) ** n) ** (-1 / n)
const SHAPES: Record<Recipe['body'], { R: number; f: (t: number) => number }> =
	{
		puff: { R: 52, f: (t) => 1 + 0.06 * Math.cos(9 * t) },
		bean: { R: 56, f: (t) => superellipse(t, 0.86, 1, 3.6) },
		drop: { R: 52, f: (t) => 1 + 0.55 * Math.max(0, -Math.sin(t)) ** 7 },
		blob: {
			R: 55,
			f: (t) => 1 + 0.05 * Math.sin(2 * t + 1) + 0.04 * Math.sin(3 * t + 2),
		},
		mochi: { R: 52, f: (t) => superellipse(t, 1.3, 0.86, 2.6) },
	}

type Geom = {
	R: number
	f: (t: number) => number
	cy: number
	top: number
	hw: number
	ey: number
	ex: number
}
function geom(body: Recipe['body']): Geom {
	const s = SHAPES[body]
	const cy = GROUND - s.R * s.f(Math.PI / 2)
	const top = cy - s.R * s.f(-Math.PI / 2)
	const hw = s.R * s.f(0)
	const ey = body === 'drop' ? cy + 6 : body === 'mochi' ? cy - 2 : cy - 6
	return { ...s, cy, top, hw, ey, ex: hw * 0.38 }
}

/** The outline as a smooth closed path (Catmull-Rom through 56 points). */
function bodyPath(g: Geom, wob: number, phase: number, n = 56): string {
	const p: [number, number][] = []
	for (let i = 0; i < n; i++) {
		const t = (i / n) * TAU
		const w =
			1 + wob * (Math.sin(3 * t + phase) + 0.6 * Math.sin(5 * t - phase * 1.3))
		const r = g.R * g.f(t) * w
		p.push([100 + r * Math.cos(t), g.cy + r * Math.sin(t)])
	}
	const num = (v: number) => v.toFixed(2)
	let d = `M${num(p[0][0])} ${num(p[0][1])}`
	for (let i = 0; i < n; i++) {
		const a = p[(i - 1 + n) % n]
		const b = p[i]
		const c = p[(i + 1) % n]
		const e = p[(i + 2) % n]
		d += `C${num(b[0] + (c[0] - a[0]) / 6)} ${num(b[1] + (c[1] - a[1]) / 6)} ${num(c[0] - (e[0] - b[0]) / 6)} ${num(c[1] - (e[1] - b[1]) / 6)} ${num(c[0])} ${num(c[1])}`
	}
	return `${d}Z`
}

type EyeKind = Recipe['eyes'] | 'big' | 'heart'
function eye(kind: EyeKind, ink: string): string {
	const W = INK.paper
	switch (kind) {
		case 'dot':
			return `<g class="pu"><ellipse rx="7" ry="8.6" fill="${ink}"/><circle cx="2.6" cy="-3.2" r="2.6" fill="${W}"/><circle cx="-2.4" cy="3" r="1.1" fill="${W}" opacity=".8"/></g>`
		case 'sparkle':
			return `<g class="pu"><ellipse rx="9.6" ry="11" fill="${ink}"/><ellipse rx="6" ry="6.5" cy="2.5" fill="${INK.iris}" opacity=".45"/><circle cx="3.4" cy="-4" r="3.6" fill="${W}"/><circle cx="-3.2" cy="4.2" r="1.6" fill="${W}"/><circle cx="4" cy="3.5" r=".9" fill="${W}"/></g>`
		case 'big':
			return `<ellipse rx="11" ry="12.5" fill="${W}" stroke="${ink}" stroke-width="2"/><g class="pu"><circle r="5.4" fill="${ink}"/><circle cx="1.8" cy="-2" r="1.7" fill="${W}"/></g>`
		case 'happy':
			return `<path d="M-8 3 Q0 -9 8 3" stroke="${ink}" stroke-width="4.6" fill="none" stroke-linecap="round"/>`
		case 'sleepy':
			return `<path d="M-8 -1 Q0 6 8 -1" stroke="${ink}" stroke-width="4.2" fill="none" stroke-linecap="round"/>`
		case 'heart':
			return `<g class="pu"><path d="M0 7 C-10 0 -9 -9 -3.5 -8 C-1.5 -7.6 0 -6 0 -4.5 C0 -6 1.5 -7.6 3.5 -8 C9 -9 10 0 0 7Z" fill="${INK.heart}"/><circle cx="-3.6" cy="-4.6" r="1.6" fill="${W}" opacity=".9"/></g>`
		default:
			return ''
	}
}

function mouth(kind: Recipe['mouth'], ink: string): string {
	const y = 0
	switch (kind) {
		case 'smile':
			return `<path d="M54 ${y} Q60 ${y + 6} 66 ${y}" stroke="${ink}" stroke-width="2.6" fill="none" stroke-linecap="round"/>`
		case 'open':
			return `<path d="M53 ${y} Q60 ${y + 12} 67 ${y} Z" fill="${ink}" stroke="${ink}" stroke-width="1.5" stroke-linejoin="round"/><ellipse cx="60" cy="${y + 5.5}" rx="3.4" ry="2" fill="${INK.tongue}"/>`
		case 'cat':
			return `<path d="M52 ${y} Q56 ${y + 4.5} 60 ${y} Q64 ${y + 4.5} 68 ${y}" stroke="${ink}" stroke-width="2.4" fill="none" stroke-linecap="round"/>`
		case 'o':
			return `<ellipse cx="60" cy="${y + 2}" rx="2.8" ry="3.4" fill="${ink}"/>`
		default:
			return `<path d="M52 ${y} H68 Q60 ${y + 11} 52 ${y} Z" fill="${ink}" stroke="${ink}" stroke-width="1.2" stroke-linejoin="round"/><path d="M54.5 ${y + 1.2} H65.5" stroke="${INK.paper}" stroke-width="2" stroke-linecap="round"/>`
	}
}

// Extras are drawn on a 120-wide grid with the body's top at `t` and its eyes at `e`.
function extra(
	kind: Recipe['extra'],
	t: number,
	e: number,
	ink: string
): string {
	switch (kind) {
		case 'sprout':
			return `<path d="M60 ${t + 2} Q61 ${t - 6} 60 ${t - 11}" stroke="${INK.stem}" stroke-width="2.4" fill="none" stroke-linecap="round"/><path d="M60 ${t - 10} Q49 ${t - 21} 42 ${t - 12} Q51 ${t - 6} 60 ${t - 10}Z" fill="${INK.leaf}"/><path d="M60 ${t - 10} Q71 ${t - 23} 80 ${t - 15} Q69 ${t - 6} 60 ${t - 10}Z" fill="${INK.leafLight}"/>`
		case 'seed': {
			let s = `<path d="M60 ${t + 2} Q58 ${t - 7} 61 ${t - 15}" stroke="${ink}" stroke-width="1.6" fill="none" stroke-linecap="round" opacity=".8"/>`
			for (let i = 0; i < 7; i++) {
				const a = ((-160 + i * 23) * Math.PI) / 180
				const x = (61 + Math.cos(a) * 8).toFixed(1)
				const y = (t - 15 + Math.sin(a) * 8).toFixed(1)
				s += `<path d="M61 ${t - 15} L${x} ${y}" stroke="${ink}" stroke-width="1.3" stroke-linecap="round" opacity=".8"/><circle cx="${x}" cy="${y}" r="1.3" fill="${INK.paper}" stroke="${ink}" stroke-width=".6"/>`
			}
			return s
		}
		case 'beanie':
			return `<path d="M33 ${t + 14} Q33 ${t - 8} 60 ${t - 8} Q87 ${t - 8} 87 ${t + 14} Z" fill="${INK.beanie}"/><path d="M40 ${t - 2} V${t + 12} M48 ${t - 6} V${t + 12} M56 ${t - 8} V${t + 12} M64 ${t - 8} V${t + 12} M72 ${t - 6} V${t + 12} M80 ${t - 2} V${t + 12}" stroke="${INK.beanieRib}" stroke-width="1.6"/><rect x="30" y="${t + 9}" width="60" height="9" rx="4.5" fill="${INK.beanieBand}"/><circle cx="60" cy="${t - 10}" r="5.5" fill="${INK.paper}"/>`
		case 'crown':
			return `<path d="M43 ${t + 3} L45 ${t - 12} L52.5 ${t - 4} L60 ${t - 15} L67.5 ${t - 4} L75 ${t - 12} L77 ${t + 3} Z" fill="${INK.gold}" stroke="${INK.goldEdge}" stroke-width="1.4" stroke-linejoin="round"/><circle cx="60" cy="${t - 3}" r="2.2" fill="${INK.gem}"/><circle cx="50" cy="${t - 1}" r="1.6" fill="${INK.gemAlt}"/><circle cx="70" cy="${t - 1}" r="1.6" fill="${INK.gemAlt}"/>`
		case 'flower': {
			let s = ''
			for (let i = 0; i < 5; i++) {
				const a = (i * 72 * Math.PI) / 180
				s += `<circle cx="${(80 + Math.cos(a) * 4.4).toFixed(1)}" cy="${(t + 8 + Math.sin(a) * 4.4).toFixed(1)}" r="3.8" fill="${INK.petal}"/>`
			}
			return `${s}<circle cx="80" cy="${t + 8}" r="2.8" fill="${INK.gold}"/>`
		}
		case 'headphones':
			return `<path d="M30 ${e + 2} A30 32 0 0 1 90 ${e + 2}" stroke="${INK.headband}" stroke-width="5" fill="none" stroke-linecap="round"/><rect x="22" y="${e - 6}" width="11" height="20" rx="5" fill="${INK.cup}"/><rect x="87" y="${e - 6}" width="11" height="20" rx="5" fill="${INK.cup}"/>`
		case 'glasses':
			return `<circle cx="48" cy="${e}" r="9" fill="${INK.paper}" fill-opacity=".25" stroke="${ink}" stroke-width="2.2"/><circle cx="72" cy="${e}" r="9" fill="${INK.paper}" fill-opacity=".25" stroke="${ink}" stroke-width="2.2"/><path d="M57 ${e} Q60 ${e - 3} 63 ${e}" stroke="${ink}" stroke-width="2.2" fill="none"/>`
		default:
			return ''
	}
}

const MOOD_FACE: Record<Mood, { eyes?: EyeKind; mouth?: Recipe['mouth'] }> = {
	none: {},
	happy: { eyes: 'happy', mouth: 'open' },
	excited: { eyes: 'sparkle', mouth: 'grin' },
	love: { eyes: 'heart', mouth: 'smile' },
	surprised: { eyes: 'big', mouth: 'o' },
	sleepy: { eyes: 'sleepy', mouth: 'o' },
}
export const faceFor = (r: Recipe, mood: Mood) => ({
	eyes: MOOD_FACE[mood].eyes ?? r.eyes,
	mouth: MOOD_FACE[mood].mouth ?? r.mouth,
})
export const inkFor = (r: Recipe) =>
	r.color === 'coal' ? INK.eyeOnDark : INK.eye

let uid = 0
/** A Waftling as a standalone SVG string, at rest (thumbnails, patterns, the saved picture). */
export function flatSVG(r: Recipe, mood: Mood = 'none'): string {
	const id = `w${++uid}`
	const g = geom(r.body)
	const col = BODY_COLORS[r.color]
	const ink = inkFor(r)
	const k = 1.7
	const front = r.extra === 'glasses' || r.extra === 'headphones'
	const ex =
		r.extra === 'none'
			? ''
			: `<g transform="translate(${100 - 60 * k} ${g.top}) scale(${k})">${extra(r.extra, 0, (g.ey - g.top) / k, ink)}</g>`
	const hx = 100 - g.hw * 0.42
	const hy = g.top + (g.cy - g.top) * 0.42
	const f = faceFor(r, mood)
	const eyes =
		f.eyes === 'wink' ? (['dot', 'happy'] as const) : [f.eyes, f.eyes]
	const d = bodyPath(g, 0, 0)
	return `<svg xmlns="${NS}" viewBox="0 0 200 200" width="200" height="200" aria-hidden="true"><defs><radialGradient id="g${id}" cx=".36" cy=".26" r=".9"><stop offset="0" stop-color="${mix(col, 0.5)}"/><stop offset=".55" stop-color="${col}"/><stop offset="1" stop-color="${mix(col, 0.25, INK.deep)}"/></radialGradient><linearGradient id="l${id}" x1="0" y1="0" x2=".8" y2="1"><stop offset="0" stop-color="${INK.paper}" stop-opacity=".7"/><stop offset=".45" stop-color="${INK.paper}" stop-opacity="0"/></linearGradient><radialGradient id="s${id}" cx="${(100 + g.hw * 0.6) / 200}" cy="${(GROUND + 6) / 200}" r=".42"><stop offset="0" stop-color="${INK.shade}" stop-opacity=".26"/><stop offset="1" stop-color="${INK.shade}" stop-opacity="0"/></radialGradient><clipPath id="c${id}"><path class="cp" d="${d}"/></clipPath></defs>
<ellipse class="sh" cx="100" cy="${GROUND + 1}" rx="${(44 * g.hw) / 56}" ry="6" fill="${INK.ground}" opacity=".28"/>
<g class="root"><path class="bd" d="${d}" fill="url(#g${id})"/><g clip-path="url(#c${id})"><rect width="200" height="200" fill="url(#s${id})"/><path class="rim" d="${d}" fill="none" stroke="url(#l${id})" stroke-width="7"/></g>
<ellipse cx="${hx}" cy="${hy}" rx="${g.hw * 0.22}" ry="${g.hw * 0.12}" fill="${INK.paper}" opacity=".45" transform="rotate(-30 ${hx} ${hy})"/>
${r.cheeks ? `<ellipse cx="${100 - g.hw * 0.62}" cy="${g.ey + 15}" rx="9" ry="5.5" fill="${INK.cheek}" opacity=".42"/><ellipse cx="${100 + g.hw * 0.62}" cy="${g.ey + 15}" rx="9" ry="5.5" fill="${INK.cheek}" opacity=".42"/>` : ''}
<g class="e0" transform="translate(${100 - g.ex} ${g.ey})">${eye(eyes[0], ink)}</g><g class="e1" transform="translate(${100 + g.ex} ${g.ey})">${eye(eyes[1], ink)}</g>
<g class="mo"><g transform="translate(${100 - 60 * 1.55} ${g.ey + 21}) scale(1.55)">${mouth(f.mouth, ink)}</g></g>
<g class="ac">${front ? '' : ex}</g>${front ? ex : ''}</g><g class="fx"></g></svg>`
}

type Spark = {
	el: SVGGElement
	x: number
	y: number
	vx: number
	vy: number
	life: number
	max: number
	kind: Particle
	rot: number
}

/** A live flat Waftling inside `host`. */
export class FlatRig implements Rig {
	body = new Body()
	visible = true
	private g!: Geom
	private recipe!: Recipe
	private els!: Record<
		'root' | 'bd' | 'cp' | 'rim' | 'sh' | 'e0' | 'e1' | 'mo' | 'ac' | 'fx',
		SVGElement
	>
	private pupils: SVGElement[] = []
	private sparks: Spark[] = []
	private stop: () => void

	constructor(
		public host: HTMLElement,
		recipe: Recipe,
		mood: Mood = 'none'
	) {
		this.body.mood = mood
		this.body.emit = (kind, n) => this.emit(kind, n)
		this.set(recipe)
		this.stop = animate(this)
	}

	set(recipe: Recipe) {
		this.recipe = recipe
		this.body.feel = recipe.feel
		this.body.energy = recipe.energy
		this.g = geom(recipe.body)
		this.host.innerHTML = flatSVG(recipe, this.body.mood)
		const svg = this.host.firstElementChild as SVGSVGElement
		svg.style.cssText = 'width:100%;height:100%;display:block;overflow:visible'
		const q = (c: string) => svg.querySelector(`.${c}`) as SVGElement
		this.els = {
			root: q('root'),
			bd: q('bd'),
			cp: q('cp'),
			rim: q('rim'),
			sh: q('sh'),
			e0: q('e0'),
			e1: q('e1'),
			mo: q('mo'),
			ac: q('ac'),
			fx: q('fx'),
		}
		this.pupils = [...svg.querySelectorAll<SVGElement>('.pu')]
		this.sparks = []
		this.draw(0)
	}

	mood(mood: Mood) {
		this.body.setMood(mood)
		const f = faceFor(this.recipe, mood)
		const ink = inkFor(this.recipe)
		const eyes =
			f.eyes === 'wink' ? (['dot', 'happy'] as const) : [f.eyes, f.eyes]
		this.els.e0.innerHTML = eye(eyes[0], ink)
		this.els.e1.innerHTML = eye(eyes[1], ink)
		this.els.mo.innerHTML = `<g transform="translate(${100 - 60 * 1.55} ${this.g.ey + 21}) scale(1.55)">${mouth(f.mouth, ink)}</g>`
		this.pupils = [...this.host.querySelectorAll<SVGElement>('.pu')]
	}

	draw(dt: number) {
		const b = this.body
		const g = this.g
		const num = (v: number) => v.toFixed(3)
		const e = this.els
		e.root.setAttribute(
			'transform',
			`translate(0 ${num(b.y)}) rotate(${num(b.lean.x)} 100 ${GROUND}) translate(100 ${GROUND}) scale(${num(b.sx)} ${num(b.sy)}) translate(-100 -${GROUND})`
		)
		if (dt) {
			const d = bodyPath(g, b.wob, b.t * 14)
			e.bd.setAttribute('d', d)
			e.cp.setAttribute('d', d)
			e.rim.setAttribute('d', d)
		}
		const lift = -b.y
		e.sh.setAttribute('rx', num(((44 * g.hw) / 56) * (1 - lift / 260)))
		e.sh.setAttribute('opacity', num(0.28 * (1 - lift / 220)))
		const lx = b.look.x
		const ly = b.look.y
		e.e0.setAttribute(
			'transform',
			`translate(${num(100 - g.ex + lx * 2)} ${num(g.ey + ly * 1.5)}) scale(1 ${num(b.blink)})`
		)
		e.e1.setAttribute(
			'transform',
			`translate(${num(100 + g.ex + lx * 2)} ${num(g.ey + ly * 1.5)}) scale(1 ${num(b.blink)})`
		)
		for (const p of this.pupils)
			p.setAttribute('transform', `translate(${num(lx * 3)} ${num(ly * 2.6)})`)
		e.mo.setAttribute('transform', `translate(${num(lx * 1.5)} ${num(ly)})`)
		e.ac.setAttribute(
			'transform',
			`rotate(${num(b.extra.x)} 100 ${num(g.top + 4)})`
		)
		if (dt) this.stepSparks(dt)
	}

	private emit(kind: Particle, n: number) {
		const g = this.g
		for (let i = 0; i < n; i++) {
			const el = document.createElementNS(NS, 'g')
			let x = 100 + (Math.random() - 0.5) * g.hw * 1.3
			const y = g.top + 8 + this.body.y
			let vx = (Math.random() - 0.5) * 60
			let vy = -50 - Math.random() * 40
			let life = 1.6
			if (kind === 'heart')
				el.innerHTML = `<path d="M0 6 C-9 0 -8 -8 -3 -7 C-1 -6.6 0 -5 0 -4 C0 -5 1 -6.6 3 -7 C8 -8 9 0 0 6Z" fill="${INK.gem}" stroke="${INK.paper}" stroke-width="1.2"/>`
			if (kind === 'spark') {
				el.innerHTML = `<path d="M0 -7 L1.6 -1.6 L7 0 L1.6 1.6 L0 7 L-1.6 1.6 L-7 0 L-1.6 -1.6Z" fill="${INK.spark}"/>`
				vx = (Math.random() - 0.5) * 240
				vy = -120 - Math.random() * 130
				life = 0.9
			}
			if (kind === 'z') {
				el.innerHTML = `<text font-weight="800" font-size="${13 + Math.random() * 6}" fill="${INK.paper}">z</text>`
				x = 100 + g.hw * 0.55
				vx = 18
				vy = -28
				life = 2.3
			}
			this.els.fx.appendChild(el)
			this.sparks.push({
				el,
				x,
				y,
				vx,
				vy,
				life,
				max: life,
				kind,
				rot: Math.random() * 40 - 20,
			})
		}
	}

	private stepSparks(dt: number) {
		this.sparks = this.sparks.filter((p) => {
			p.life -= dt
			if (p.life <= 0) {
				p.el.remove()
				return false
			}
			p.x += p.vx * dt
			p.y += p.vy * dt
			if (p.kind === 'spark') p.vy += 280 * dt
			if (p.kind === 'z') p.vx = 18 + Math.sin(p.life * 4) * 22
			const a = p.life / p.max
			const s = p.kind === 'heart' ? 0.7 + 0.7 * (1 - a) : 1
			p.el.setAttribute(
				'transform',
				`translate(${p.x.toFixed(1)} ${p.y.toFixed(1)}) rotate(${p.rot.toFixed(0)}) scale(${s.toFixed(2)})`
			)
			p.el.setAttribute('opacity', Math.min(1, a * 2).toFixed(2))
			return true
		})
	}

	destroy() {
		this.stop()
		this.host.innerHTML = ''
	}
}
