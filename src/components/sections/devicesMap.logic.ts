// The Devices map's layout: groups of absolutely positioned cards and the lines
// between them. The idea (cards plus one SVG layer of lines) follows T3 Code's
// environments map, MIT licensed:
// https://github.com/pingdotgg/t3code/blob/a42329e46c73b29c096d71fecf3b01113ada87c2/apps/web/src/components/settings/environmentsMap.logic.ts
// The layout itself is our own and smaller: groups flow in rows like text.

import type { Contact, DeviceKind } from '@/core'

export const CARD_W = 116
export const CARD_H = 76
const GAP = 12
/** Room inside a group's box for its label and padding. */
const PAD = 12
const LABEL = 22

export type LinkState = 'direct' | 'relay' | 'offline'

export interface MapCard {
	/** A device id, or `person:<id>` for a folded contact. */
	key: string
	name: string
	kind: DeviceKind | 'person'
	x: number
	y: number
	/** The contact this card opens, if it is one. */
	contactId?: string
	/** How this device is linked to this one; none for a device met only through a list. */
	link?: LinkState
	holds?: boolean
	/** A held send waits for this device. */
	waiting?: boolean
	/** Folded contacts: how many devices are inside. */
	count?: number
	me?: boolean
}

export interface MapGroup {
	key: string
	label: string
	x: number
	y: number
	w: number
	h: number
	/** People can be folded into one bubble. */
	foldable: boolean
	open: boolean
}

export interface MapLine {
	key: string
	/** Corners from this device's card centre to the other's, as `x,y` pairs. */
	points: [number, number][]
	state: LinkState
}

export interface MapLayout {
	groups: MapGroup[]
	cards: MapCard[]
	lines: MapLine[]
	height: number
}

export function linkOf(c: Contact): LinkState {
	if (!c.online) return 'offline'
	return c.route === 'relay' ? 'relay' : 'direct'
}

const rank: Record<LinkState, number> = { direct: 0, relay: 1, offline: 2 }

/** One person: contacts that list each other's devices are the same person. */
export interface Person {
	key: string
	contacts: Contact[]
	/** Their devices this device isn't paired with, as they shared them. */
	others: { id: string; name: string; deviceKind: DeviceKind; holds: boolean }[]
}

export function groupPeople(contacts: Contact[]): Person[] {
	const people: Person[] = []
	for (const c of contacts) {
		const ids = new Set([c.id, ...(c.devices ?? []).map((d) => d.id)])
		const same = people.filter((p) =>
			p.contacts.some(
				(o) => ids.has(o.id) || (o.devices ?? []).some((d) => d.id === c.id)
			)
		)
		const merged: Person = { key: c.id, contacts: [c], others: [] }
		for (const p of same) {
			merged.contacts.push(...p.contacts)
			people.splice(people.indexOf(p), 1)
		}
		merged.key = merged.contacts.map((o) => o.id).sort()[0] ?? c.id
		people.push(merged)
	}
	for (const p of people) {
		const paired = new Set(p.contacts.map((c) => c.id))
		const seen = new Set<string>()
		for (const d of p.contacts.flatMap((c) => c.devices ?? [])) {
			if (paired.has(d.id) || seen.has(d.id)) continue
			seen.add(d.id)
			p.others.push(d)
		}
	}
	return people
}

export function layoutMap({
	me,
	contacts,
	open,
	width,
	labels,
	waiting = new Set(),
}: {
	me: { id: string; name: string; kind: DeviceKind; holds?: boolean }
	contacts: Contact[]
	/** Person keys unfolded by the user. */
	open: ReadonlySet<string>
	width: number
	labels: { myDevices: string }
	/** Device ids a held send waits for. */
	waiting?: ReadonlySet<string>
}): MapLayout {
	const visible = contacts.filter((c) => !c.blocked)
	const mine = visible.filter((c) => c.kind === 'myDevice')
	const people = groupPeople(visible.filter((c) => c.kind !== 'myDevice'))
	const maxCols = Math.max(
		1,
		Math.floor((width - 2 * PAD + GAP) / (CARD_W + GAP))
	)

	type Draft = {
		group: Omit<MapGroup, 'x' | 'y' | 'w' | 'h'>
		cards: Omit<MapCard, 'x' | 'y'>[]
	}
	const drafts: Draft[] = [
		{
			group: {
				key: 'mine',
				label: labels.myDevices,
				foldable: false,
				open: true,
			},
			cards: [
				{ key: me.id, name: me.name, kind: me.kind, me: true, holds: me.holds },
				...mine.map((c) => ({
					key: c.id,
					name: c.name,
					kind: c.deviceKind,
					contactId: c.id,
					link: linkOf(c),
					holds: c.holds,
					waiting: waiting.has(c.id),
				})),
			],
		},
	]
	for (const p of people) {
		const first = p.contacts[0]
		if (!first) continue
		const isOpen = open.has(p.key)
		const best = p.contacts
			.map(linkOf)
			.sort((a, b) => rank[a] - rank[b])[0] as LinkState
		const cards: Omit<MapCard, 'x' | 'y'>[] = isOpen
			? [
					...p.contacts.map((c) => ({
						key: c.id,
						name: c.name,
						kind: c.deviceKind,
						contactId: c.id,
						link: linkOf(c),
						holds: c.holdsForContacts,
						waiting: waiting.has(c.id),
					})),
					...p.others.map((d) => ({
						key: d.id,
						name: d.name,
						kind: d.deviceKind,
						holds: d.holds,
						waiting: waiting.has(d.id),
						contactId: first.id,
					})),
				]
			: [
					{
						key: `person:${p.key}`,
						name: first.name,
						kind: 'person',
						contactId: first.id,
						link: best,
						count: p.contacts.length + p.others.length,
						holds:
							p.others.some((d) => d.holds) ||
							p.contacts.some((c) => c.holdsForContacts),
						waiting: [...p.contacts, ...p.others].some((d) =>
							waiting.has(d.id)
						),
					},
				]
		drafts.push({
			group: { key: p.key, label: first.name, foldable: true, open: isOpen },
			cards,
		})
	}

	// Flow the group boxes in rows, like words in a line.
	const groups: MapGroup[] = []
	const cards: MapCard[] = []
	let x = 0
	let y = 0
	let rowH = 0
	for (const { group, cards: groupCards } of drafts) {
		const cols = Math.min(groupCards.length, maxCols)
		const rows = Math.ceil(groupCards.length / cols)
		const w = cols * CARD_W + (cols - 1) * GAP + 2 * PAD
		const h = LABEL + rows * CARD_H + (rows - 1) * GAP + 2 * PAD
		if (x > 0 && x + w > width) {
			x = 0
			y += rowH + GAP * 2
			rowH = 0
		}
		groups.push({ ...group, x, y, w, h })
		groupCards.forEach((card, i) => {
			cards.push({
				...card,
				x: x + PAD + (i % cols) * (CARD_W + GAP),
				y: y + PAD + LABEL + Math.floor(i / cols) * (CARD_H + GAP),
			})
		})
		x += w + GAP * 2
		rowH = Math.max(rowH, h)
	}

	// Lines run in the gaps beside and above the groups, never across a
	// group's title: out of my card to the left gap, along it to the row gap
	// above the other group, to the gap at that group's left, then in.
	const self = cards.find((c) => c.me)
	const lines: MapLine[] = []
	if (self) {
		const sy = self.y + CARD_H / 2
		const left = -GAP
		for (const c of cards) {
			if (c.me || !c.link || (c.kind !== 'person' && c.key !== c.contactId))
				continue
			const g = groups.find(
				(g) => c.x > g.x && c.x < g.x + g.w && c.y > g.y && c.y < g.y + g.h
			)
			const cy = c.y + CARD_H / 2
			const gx = g ? g.x - GAP : left
			const points: [number, number][] = [
				[self.x + CARD_W / 2, sy],
				[left, sy],
			]
			if (gx !== left) {
				const above = (g?.y ?? 0) - GAP
				points.push([left, above], [gx, above])
			}
			points.push([gx, cy], [c.x + CARD_W / 2, cy])
			lines.push({ key: c.key, points, state: c.link })
		}
	}
	return { groups, cards, lines, height: y + rowH }
}
