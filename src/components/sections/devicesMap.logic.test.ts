import { describe, expect, it } from 'vitest'
import type { Contact } from '@/core'
import { CARD_W, groupPeople, layoutMap } from './devicesMap.logic'

const contact = (id: string, extra: Partial<Contact> = {}): Contact => ({
	id,
	name: id,
	kind: 'person',
	trusted: false,
	blocked: false,
	pairedAtMs: 0,
	acceptedDropFolders: [],
	saveDir: null,
	seals: true,
	holds: false,
	holdsForContacts: false,
	online: true,
	lastSeenMs: null,
	photo: null,
	deviceKind: 'computer',
	renamed: false,
	ownName: id,
	favorite: false,
	myDeviceRequest: null,
	devices: [],
	route: 'direct',
	...extra,
})

const me = { id: 'me', name: 'Me', kind: 'computer' as const }
const labels = { myDevices: 'My devices' }

describe('devices map layout', () => {
	it('shows my devices in full and folds each person into one bubble', () => {
		const sam = contact('sam', {
			devices: [
				{ id: 'sam-phone', name: 'Phone', deviceKind: 'phone', holds: true },
			],
		})
		const layout = layoutMap({
			me,
			contacts: [contact('laptop', { kind: 'myDevice' }), sam],
			open: new Set(),
			width: 800,
			labels,
		})
		expect(layout.groups.map((g) => g.key)).toEqual(['mine', 'sam'])
		expect(layout.cards.map((c) => c.key)).toEqual([
			'me',
			'laptop',
			'person:sam',
		])
		const bubble = layout.cards[2]
		expect(bubble?.count).toBe(2)
		expect(bubble?.holds).toBe(true)
		expect(layout.lines.map((l) => l.key)).toEqual(['laptop', 'person:sam'])
	})

	it('opens a bubble into its devices; only paired ones get a line', () => {
		const sam = contact('sam', {
			route: 'relay',
			devices: [
				{ id: 'sam-phone', name: 'Phone', deviceKind: 'phone', holds: false },
			],
		})
		const layout = layoutMap({
			me,
			contacts: [sam],
			open: new Set(['sam']),
			width: 800,
			labels,
		})
		expect(layout.cards.map((c) => c.key)).toEqual(['me', 'sam', 'sam-phone'])
		expect(layout.lines).toHaveLength(1)
		expect(layout.lines[0]?.state).toBe('relay')
	})

	it('marks offline links and leaves blocked contacts off the map', () => {
		const layout = layoutMap({
			me,
			contacts: [
				contact('a', { online: false }),
				contact('b', { blocked: true }),
			],
			open: new Set(),
			width: 800,
			labels,
		})
		expect(layout.lines.map((l) => [l.key, l.state])).toEqual([
			['person:a', 'offline'],
		])
	})

	it('wraps groups and cards to the width so nothing runs off a phone', () => {
		const width = 320
		const layout = layoutMap({
			me,
			contacts: ['a', 'b', 'c'].map((id) => contact(id, { kind: 'myDevice' })),
			open: new Set(),
			width,
			labels,
		})
		for (const c of layout.cards)
			expect(c.x + CARD_W).toBeLessThanOrEqual(width)
		expect(new Set(layout.cards.map((c) => c.y)).size).toBeGreaterThan(1)
	})

	it('treats contacts that share each other’s devices as one person', () => {
		const people = groupPeople([
			contact('phone', {
				devices: [
					{ id: 'laptop', name: 'L', deviceKind: 'computer', holds: false },
				],
			}),
			contact('laptop'),
			contact('other'),
		])
		expect(people.map((p) => p.contacts.map((c) => c.id).sort())).toEqual([
			['laptop', 'phone'],
			['other'],
		])
		expect(people[0]?.others).toEqual([])
	})

	it('marks holders and where a held send waits', () => {
		const layout = layoutMap({
			me: { ...me, holds: true },
			contacts: [
				contact('laptop', { kind: 'myDevice' }),
				contact('desk', { holdsForContacts: true }),
			],
			open: new Set(),
			width: 800,
			labels,
			waiting: new Set(['laptop']),
		})
		const card = (key: string) => layout.cards.find((c) => c.key === key)
		expect(card(me.id)?.holds).toBe(true)
		expect(card('laptop')?.waiting).toBe(true)
		expect(layout.cards.find((c) => c.kind === 'person')?.holds).toBe(true)
	})
})

describe('devices map lines', () => {
	// The title band: the top of a group's box, above its cards.
	const TITLE = 12 + 22
	const crosses = (
		[a, b]: [number, number][],
		g: { x: number; y: number; w: number }
	) => {
		const [x1, y1] = a as [number, number]
		const [x2, y2] = b as [number, number]
		const overlap = (lo1: number, hi1: number, lo2: number, hi2: number) =>
			Math.max(lo1, lo2) < Math.min(hi1, hi2) ||
			(lo1 === hi1 && lo1 > lo2 && lo1 < hi2)
		return (
			overlap(Math.min(x1, x2), Math.max(x1, x2), g.x, g.x + g.w) &&
			overlap(Math.min(y1, y2), Math.max(y1, y2), g.y, g.y + TITLE)
		)
	}

	it.each([300, 420, 800])('never cross a group title at %ipx', (width) => {
		const people = ['ana', 'bo', 'cy', 'di', 'ed'].map((id) => contact(id))
		const layout = layoutMap({
			me,
			contacts: [
				contact('laptop', { kind: 'myDevice' }),
				contact('phone', { kind: 'myDevice', route: 'relay' }),
				...people,
			],
			open: new Set(['bo']),
			width,
			labels,
		})
		expect(layout.lines).toHaveLength(7)
		for (const l of layout.lines) {
			for (let i = 1; i < l.points.length; i++) {
				const seg = [l.points[i - 1], l.points[i]] as [number, number][]
				for (const g of layout.groups) expect(crosses(seg, g)).toBe(false)
			}
		}
	})
})
