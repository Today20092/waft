// The Devices map's layout: this device in the middle, every other device or
// person on a ring by how it is linked. Closer means faster: direct on the
// inner ring, relay further out, offline on the outer ring.

import type { Contact } from '@/core'
import { groupPeople } from '@/lib/people'

/** A node's face, in px. */
export const NODE = 44
/** Room next to a node for its name and status. */
const LABEL_H = 34
/** Half a label's width: nodes at the sides keep it inside the map. */
const LABEL_HALF = 44
const MAX_R = 160
/** More than this crowds a phone; the rest fold into "+N more". */
export const MAX_NODES = 8

export type LinkState = 'direct' | 'relay' | 'offline'

function linkOf(c: Contact): LinkState {
	if (!c.online) return 'offline'
	return c.route === 'relay' ? 'relay' : 'direct'
}

const rank: Record<LinkState, number> = { direct: 0, relay: 1, offline: 2 }
const best = (links: LinkState[]) =>
	[...links].sort((a, b) => rank[a] - rank[b])[0] ?? 'offline'

export interface OrbitNode {
	/** A contact id, or `person:<key>` for a person. */
	key: string
	/** The contact it opens and whose face it shows. */
	contact: Contact
	person: boolean
	link: LinkState
	/** Keeps sends while devices are off. */
	holds: boolean
	/** A held send waits for this device (or one of this person's). */
	waiting: boolean
	/** People: how many devices they have. */
	count?: number
	x: number
	y: number
}

export interface OrbitLayout {
	cx: number
	cy: number
	/** Rings are ellipses this much taller than wide: a phone has height to spare. */
	squash: number
	height: number
	rings: { state: LinkState; r: number }[]
	nodes: OrbitNode[]
	/** People left off the map, for the "+N more" list. */
	hidden: OrbitNode[]
	/** Any device id (a person's other devices too) → the key of its node. */
	nodeOf: ReadonlyMap<string, string>
}

export function layoutOrbit({
	contacts,
	width,
	waiting = new Set(),
	keeping = new Set(),
}: {
	contacts: Contact[]
	width: number
	/** Device ids a held send waits for. */
	waiting?: ReadonlySet<string>
	/** Holders keeping a send of mine: they stay on the map to draw its route. */
	keeping?: ReadonlySet<string>
}): OrbitLayout {
	const visible = contacts.filter((c) => !c.blocked)
	const nodeOf = new Map<string, string>()
	const mine: Omit<OrbitNode, 'x' | 'y'>[] = visible
		.filter((c) => c.kind === 'myDevice')
		.map((c) => {
			nodeOf.set(c.id, c.id)
			return {
				key: c.id,
				contact: c,
				person: false,
				link: linkOf(c),
				holds: c.holds,
				waiting: waiting.has(c.id),
			}
		})
	const people = groupPeople(visible.filter((c) => c.kind !== 'myDevice')).map(
		(p) => {
			const key = `person:${p.key}`
			const ids = [...p.contacts.map((c) => c.id), ...p.others.map((d) => d.id)]
			for (const id of ids) nodeOf.set(id, key)
			const first = p.contacts[0] as Contact
			return {
				key,
				contact: first,
				person: true,
				link: best(p.contacts.map(linkOf)),
				// Holding for anyone, or for its owner, as their unpaired devices show.
				holds:
					p.contacts.some((c) => c.holdsForContacts || c.holds) ||
					p.others.some((d) => d.holds),
				waiting: ids.some((id) => waiting.has(id)),
				count: ids.length,
				// Keep both ends of a held send visible.
				route: ids.some((id) => waiting.has(id) || keeping.has(id)),
				// Who earns a place when the map is full.
				score: p.contacts.some((c) => c.favorite)
					? 0
					: 1 + rank[best(p.contacts.map(linkOf))],
			}
		}
	)
	// Routes fill the room my devices leave, so a desktop holding for many
	// people doesn't crowd the map; a full map still has room for one route.
	// shortcut: the first routed people in list order win, so with more than
	// that a route's ends may land in "more"; rank by route if that shows up.
	const routed = people
		.filter((p) => p.route)
		.slice(0, Math.max(2, MAX_NODES - mine.length))
	const room = Math.max(0, MAX_NODES - mine.length - routed.length)
	const kept = new Set(
		[
			...routed,
			...people
				.filter((p) => !p.route)
				.sort((a, b) => a.score - b.score)
				.slice(0, room),
		].map((p) => p.key)
	)
	// Kept people stay in their list order, so a node doesn't jump when another goes offline.
	const strip = ({ score: _, route: __, ...p }: (typeof people)[number]) => p
	const placed = [...mine, ...people.filter((p) => kept.has(p.key)).map(strip)]

	const R = Math.max(80, Math.min(MAX_R, width / 2 - LABEL_HALF))
	const squash = width < 520 ? 1.3 : 1
	const onRing = (s: LinkState) => placed.filter((n) => n.link === s)
	// A ring grows when its nodes wouldn't fit around it, and stays outside the
	// one before it, so direct is always closest.
	let prev = 0
	const rings = (['direct', 'relay', 'offline'] as const).map((state, i) => {
		const base = R * [0.58, 0.8, 1][i]
		const fits = (onRing(state).length * 120) / (Math.PI * (1 + squash))
		prev = Math.round(Math.min(R, Math.max(base, fits, prev + 28)))
		return { state, r: prev }
	})
	const radius = (s: LinkState) => rings[rank[s]]?.r ?? R
	const cx = width / 2
	const cy = Math.round(R * squash) + NODE / 2 + LABEL_H
	// Share angles across rings so an offline recipient doesn't sit directly
	// behind its holder and obscure both routes.
	// From the upper right, clockwise: one node sits where the eye starts.
	const at = (r: number, a: number) => ({
		x: Math.round(cx + r * Math.cos(a)),
		y: Math.round(cy + r * squash * Math.sin(a)),
	})
	// Try the nearest free angle first. If a crowded ring has no free
	// slot, keep the widest gap rather than landing on the last face tried.
	const nodes: OrbitNode[] = []
	for (const [i, n] of placed.entries()) {
		const a = -Math.PI / 3 + (i * 2 * Math.PI) / placed.length
		const r = radius(n.link)
		let best = at(r, a)
		let space = -1
		for (let k = 0; k < 120 && space < 1; k++) {
			const p = at(r, a + (k % 2 ? 1 : -1) * Math.ceil(k / 2) * (Math.PI / 60))
			const gap = Math.min(
				...nodes.map((o) =>
					Math.max(
						Math.abs(p.x - o.x) / (LABEL_HALF * 2 - 8),
						Math.abs(p.y - o.y) / (NODE + 24)
					)
				)
			)
			if (gap > space) {
				best = p
				space = gap
			}
		}
		nodes.push({ ...n, ...best })
	}
	const hidden = people
		.filter((p) => !kept.has(p.key))
		.map((p) => ({ ...strip(p), x: 0, y: 0 }))
	return {
		cx,
		cy,
		squash,
		height: cy * 2,
		rings,
		nodes,
		hidden,
		nodeOf,
	}
}

type Point = { x: number; y: number }
type Box = Point & { w: number; h: number }

/** Half extents around the two text lines, facing away from the hub. */
export function labelBox(p: Point, cy: number): Box {
	return {
		x: p.x,
		y: p.y + (p.y < cy ? -1 : 1) * (NODE / 2 + LABEL_H / 2),
		w: LABEL_HALF,
		h: LABEL_H / 2,
	}
}

// Separating axes of a segment and a rectangle: x, y and the line normal.
// Touching a padded edge is fine, so the path can turn at a corner.
function crosses(a: Point, b: Point, box: Box) {
	const dx = b.x - a.x
	const dy = b.y - a.y
	const x = box.x - a.x
	const y = box.y - a.y
	return (
		Math.abs(2 * x - dx) < 2 * box.w + Math.abs(dx) &&
		Math.abs(2 * y - dy) < 2 * box.h + Math.abs(dy) &&
		Math.abs(dx * y - dy * x) < box.w * Math.abs(dy) + box.h * Math.abs(dx)
	)
}

const distance = (a: Point, b: Point) => Math.hypot(b.x - a.x, b.y - a.y)

// Dijkstra on visible corners. Most links need only the straight-line check.
function connect(a: Point, b: Point, boxes: Box[], width: number) {
	const clear = (p: Point, q: Point) => !boxes.some((box) => crosses(p, q, box))
	if (clear(a, b)) return [a, b]
	const todo = new Set([a, b])
	for (const { x, y, w, h } of boxes) {
		for (const side of [x - w, x + w]) {
			if (side < 0 || side > width) continue
			todo.add({ x: side, y: y - h })
			todo.add({ x: side, y: y + h })
		}
	}
	const cost = new Map([[a, 0]])
	const via = new Map<Point, Point>()
	while (todo.size) {
		let next: Point | undefined
		let best = Infinity
		for (const p of todo) {
			const d = cost.get(p) ?? Infinity
			if (d < best) {
				best = d
				next = p
			}
		}
		if (!next || next === b) break
		todo.delete(next)
		for (const p of todo) {
			const d = best + distance(next, p)
			if (d < (cost.get(p) ?? Infinity) && clear(next, p)) {
				cost.set(p, d)
				via.set(p, next)
			}
		}
	}
	const path = [b]
	for (let p = via.get(b); p && p !== a; p = via.get(p)) path.unshift(p)
	return [a, ...path]
}

/** A spoke starts at the hub. A held send starts at its holder instead. */
export function routePath(
	layout: OrbitLayout,
	to: OrbitNode,
	from?: OrbitNode
) {
	const { cx, cy, nodes } = layout
	const hub = { x: cx, y: cy }
	const boxes = nodes.map((n) => labelBox(n, cy))
	for (const n of nodes) {
		if (n !== from && n !== to) boxes.push({ ...n, w: 26, h: 26 })
	}
	if (from) boxes.push({ ...hub, w: 32, h: 32 })
	const start = from ?? hub
	const path = connect(start, to, boxes, cx * 2)
	const edge = (p: Point, q: Point, r: number) => {
		// Leave a direction for the arrow even on a very short last segment.
		const length = distance(p, q)
		const limit = path.length === 2 ? length / 2 : length
		const t = Math.min(r, Math.max(0, limit - 1)) / (length || 1)
		return { x: p.x + (q.x - p.x) * t, y: p.y + (q.y - p.y) * t }
	}
	const first = edge(start, path[1], from ? NODE / 2 + 4 : 30)
	path[path.length - 1] = edge(to, path[path.length - 2], NODE / 2 + 6)
	path[0] = first
	return `M${path.map((p) => `${p.x} ${p.y}`).join(' L')}`
}
