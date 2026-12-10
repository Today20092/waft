// The Devices map's layout: this device in the middle, every other device or
// person on a ring by how it is linked. Closer means faster: direct on the
// inner ring, relay further out, offline on the outer ring.

import type { Contact, DeviceKind } from '@/core'

/** A node's face, in px. */
export const NODE = 44
/** Room under a node for its name and status. */
const LABEL_H = 30
/** Half a label's width: nodes at the sides keep it inside the map. */
const LABEL_HALF = 44
const MAX_R = 160
/** How far outside the outer ring a held send's route runs. */
export const ARC = 26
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

/**
 * One person: paired contacts that each list the other are the same person
 * (#347), as the core's `person_devices` counts them; one naming another alone
 * claims nothing.
 */
export interface Person {
	key: string
	contacts: Contact[]
	/** Their devices this device isn't paired with, as they shared them. */
	others: { id: string; name: string; deviceKind: DeviceKind; holds: boolean }[]
}

export function groupPeople(contacts: Contact[]): Person[] {
	const people: Person[] = []
	const lists = (c: Contact, id: string) =>
		(c.devices ?? []).some((d) => d.id === id)
	for (const c of contacts) {
		const same = people.filter((p) =>
			p.contacts.some((o) => lists(c, o.id) && lists(o, c.id))
		)
		const merged: Person = { key: c.id, contacts: [c], others: [] }
		for (const p of same) {
			merged.contacts.push(...p.contacts)
			people.splice(people.indexOf(p), 1)
		}
		merged.key = merged.contacts.map((o) => o.id).sort()[0] ?? c.id
		people.push(merged)
	}
	// A paired device that didn't list them back isn't theirs, nor an "other".
	const paired = new Set(contacts.map((c) => c.id))
	for (const p of people) {
		const seen = new Set<string>()
		for (const d of p.contacts.flatMap((c) => c.devices ?? [])) {
			if (paired.has(d.id) || seen.has(d.id)) continue
			seen.add(d.id)
			p.others.push(d)
		}
	}
	return people
}

/**
 * The person's devices paired with this one, `id` among them (#129): a send
 * to any of them asks on each one online (#309). My own devices stay alone.
 */
export function devicesOfPerson(contacts: Contact[], id: string): Contact[] {
	const people = groupPeople(contacts.filter((c) => c.kind === 'person'))
	const person = people.find((p) => p.contacts.some((c) => c.id === id))
	return person?.contacts ?? contacts.filter((c) => c.id === id)
}

/**
 * How many of the person's devices a send to `id` may reach (#129): not the
 * ones that only hold for them, as the core counts (`person_reach`).
 */
export const reachOf = (contacts: Contact[], id: string): number =>
	devicesOfPerson(contacts, id).filter((d) => d.id === id || !d.holds).length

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
				// On a held send's route: always on the map, so its arc can be drawn.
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
	const cy = Math.round((R + ARC) * squash) + 4
	// Each ring spreads its own nodes around the whole circle, so a busy ring
	// never crowds; rings start at different angles so they don't line up.
	// From the upper right, clockwise: one node sits where the eye starts.
	const at = (r: number, a: number) => ({
		x: Math.round(cx + r * Math.cos(a)),
		y: Math.round(cy + r * squash * Math.sin(a)),
	})
	// A face and its label: two nodes this close touch.
	const clashes = (p: { x: number; y: number }, o: { x: number; y: number }) =>
		Math.abs(p.x - o.x) < LABEL_HALF * 2 - 8 &&
		Math.abs(p.y - o.y) < NODE + LABEL_H - 6
	const nodes: OrbitNode[] = []
	for (const n of placed) {
		const same = onRing(n.link)
		const a =
			-Math.PI / 3 +
			rank[n.link] * 0.9 +
			(same.indexOf(n) * 2 * Math.PI) / same.length
		const r = radius(n.link)
		// Nudge along its own ring, either way, until it is clear of the others.
		let p = at(r, a)
		for (let k = 1; k <= 60 && nodes.some((o) => clashes(p, o)); k++)
			p = at(r, a + (k % 2 ? 1 : -1) * Math.ceil(k / 2) * 0.05)
		nodes.push({ ...n, ...p })
	}
	const hidden = people
		.filter((p) => !kept.has(p.key))
		.map((p) => ({ ...strip(p), x: 0, y: 0 }))
	return {
		cx,
		cy,
		squash,
		height: cy + Math.round(R * squash) + NODE / 2 + LABEL_H,
		rings,
		nodes,
		hidden,
		nodeOf,
	}
}
