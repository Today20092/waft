import { describe, expect, it } from 'vitest'
import type { Contact } from '@/core'
import { layoutOrbit, MAX_NODES, NODE, routePath } from './devicesMap.logic'

const contact = (id: string, extra: Partial<Contact> = {}): Contact => ({
	id,
	name: id,
	kind: 'person',
	blocked: false,
	pairedAtMs: 0,
	acceptedDropFolders: [],
	saveDir: null,
	overBluetooth: false,
	seals: true,
	holds: false,
	holdsForContacts: false,
	canHold: false,
	face: null,
	faceSynced: false,
	faceWaiting: false,
	protocol: 1,
	appVersion: null,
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
	person: id,
	others: [],
	reach: [id],
	handTo: false,
	...extra,
})

const ring = (layout: ReturnType<typeof layoutOrbit>, key: string) => {
	const n = layout.nodes.find((n) => n.key === key)
	// The ring's radius, undoing the ellipse's squash.
	return (
		n &&
		Math.round(Math.hypot(n.x - layout.cx, (n.y - layout.cy) / layout.squash))
	)
}

describe('devices orbit layout', () => {
	it('shows my devices one by one and folds each person into one node', () => {
		const sam = contact('sam', {
			others: [
				{ id: 'sam-phone', name: 'Phone', deviceKind: 'phone', holds: true },
			],
		})
		const layout = layoutOrbit({
			contacts: [contact('laptop', { kind: 'myDevice' }), sam],
			width: 360,
		})
		expect(layout.nodes.map((n) => n.key)).toEqual(['laptop', 'person:sam'])
		const person = layout.nodes[1]
		expect(person?.count).toBe(2)
		expect(person?.holds).toBe(true)
		expect(layout.nodeOf.get('sam-phone')).toBe('person:sam')
	})

	it('puts direct closest, then relay, then offline; leaves blocked off', () => {
		const layout = layoutOrbit({
			contacts: [
				contact('d'),
				contact('r', { route: 'relay' }),
				contact('o', { online: false }),
				contact('b', { blocked: true }),
			],
			width: 360,
		})
		const [d, r, o] = ['d', 'r', 'o'].map((k) => ring(layout, `person:${k}`))
		expect(d).toBe(layout.rings[0]?.r)
		expect(r).toBe(layout.rings[1]?.r)
		expect(o).toBe(layout.rings[2]?.r)
		expect(layout.nodeOf.has('b')).toBe(false)
	})

	it('folds the rest into "more", keeping a waiting send and its holder on the map', () => {
		const people = Array.from({ length: 12 }, (_, i) =>
			contact(`p${i}`, { online: false })
		)
		const layout = layoutOrbit({
			contacts: [contact('desk', { kind: 'myDevice' }), ...people],
			width: 360,
			waiting: new Set(['p11']),
			keeping: new Set(['p10']),
		})
		expect(layout.nodes).toHaveLength(MAX_NODES)
		expect(layout.hidden).toHaveLength(13 - MAX_NODES)
		const keys = layout.nodes.map((n) => n.key)
		expect(keys).toContain('desk')
		expect(keys).toContain('person:p11')
		expect(keys).toContain('person:p10')
		expect(layout.nodes.find((n) => n.key === 'person:p11')?.waiting).toBe(true)
	})

	it('keeps a held send’s route on a map full of my own devices', () => {
		const mine = Array.from({ length: MAX_NODES }, (_, i) =>
			contact(`m${i}`, { kind: 'myDevice' })
		)
		const layout = layoutOrbit({
			contacts: [...mine, contact('holder'), contact('sara'), contact('x')],
			width: 360,
			waiting: new Set(['sara']),
			keeping: new Set(['holder']),
		})
		const keys = layout.nodes.map((n) => n.key)
		expect(keys).toContain('person:sara')
		expect(keys).toContain('person:holder')
		expect(layout.hidden.map((n) => n.key)).toEqual(['person:x'])
	})

	it('keeps a desktop holding for many people to the node limit', () => {
		const people = Array.from({ length: 15 }, (_, i) => contact(`p${i}`))
		const layout = layoutOrbit({
			contacts: [contact('desk', { kind: 'myDevice' }), ...people],
			width: 360,
			waiting: new Set(people.map((p) => p.id)),
		})
		expect(layout.nodes).toHaveLength(MAX_NODES)
		expect(layout.hidden).toHaveLength(16 - MAX_NODES)
	})

	it.each([300, 360, 800])('keeps nodes and labels inside %ipx', (width) => {
		const layout = layoutOrbit({
			contacts: Array.from({ length: 8 }, (_, i) =>
				contact(`p${i}`, {
					online: i % 3 !== 0,
					route: i % 2 ? 'relay' : 'direct',
				})
			),
			width,
		})
		for (const n of layout.nodes) {
			expect(n.x - 44).toBeGreaterThanOrEqual(0)
			expect(n.x + 44).toBeLessThanOrEqual(width)
			expect(n.y - NODE / 2).toBeGreaterThanOrEqual(0)
			expect(n.y + NODE / 2).toBeLessThanOrEqual(layout.height)
		}
	})

	it.each([
		['all direct', () => true],
		['mixed', (i: number) => i % 3 !== 0],
	])('never overlaps two faces when the map is full (%s)', (_, online) => {
		const layout = layoutOrbit({
			contacts: Array.from({ length: MAX_NODES }, (_, i) =>
				contact(`p${i}`, { online: online(i) })
			),
			width: 340,
		})
		for (const a of layout.nodes)
			for (const b of layout.nodes)
				if (a !== b)
					expect(
						Math.abs(a.x - b.x) >= 80 || Math.abs(a.y - b.y) >= NODE + 24
					).toBe(true)
	})

	it('keeps the last face visible on a crowded phone with all three rings', () => {
		const { nodes } = layoutOrbit({
			width: 324,
			contacts: [
				'direct',
				'relay',
				'offline',
				'direct',
				'relay',
				'direct',
				'direct',
				'direct',
			].map((link, i) =>
				contact(String(i), {
					kind: i < 3 ? 'myDevice' : 'person',
					online: link !== 'offline',
					route: link === 'relay' ? 'relay' : 'direct',
				})
			),
		})
		expect(nodes).toHaveLength(8)
		for (const a of nodes)
			for (const b of nodes)
				if (a !== b)
					expect(Math.hypot(a.x - b.x, a.y - b.y)).toBeGreaterThanOrEqual(NODE)
	})

	it('badges a person whose paired desktop holds for its owner', () => {
		const layout = layoutOrbit({
			contacts: [
				contact('phone', { person: 'pc' }),
				contact('pc', { holds: true, person: 'pc' }),
			],
			width: 360,
		})
		expect(layout.nodes.map((n) => [n.key, n.holds])).toEqual([
			['person:pc', true],
		])
	})
})

describe('map connections', () => {
	const layout = layoutOrbit({
		width: 336,
		contacts: [
			contact('desktop', { kind: 'myDevice', holds: true }),
			contact('one', { online: false }),
			contact('two', { online: false }),
			contact('mac', { online: false }),
		],
	})
	const [desktop, , , mac] = layout.nodes
	const points = (d: string) =>
		d
			.slice(1)
			.split(' L')
			.map((p) => p.split(' ').map(Number))

	it('aims the last segment at the offline face on a tall phone ring', () => {
		const path = points(routePath(layout, mac, desktop))
		expect(path).toHaveLength(2)
		const [x, y] = path[path.length - 1]
		const [px, py] = path[path.length - 2]
		expect(Math.hypot(mac.x - x, mac.y - y)).toBeCloseTo(NODE / 2 + 6)
		expect(Math.atan2(y - py, x - px)).toBeCloseTo(
			Math.atan2(mac.y - y, mac.x - x)
		)
		expect(Math.hypot(x - px, y - py)).toBeGreaterThan(0)
	})

	it('uses the straight line when clear and clips the spoke at both faces', () => {
		const path = points(routePath(layout, desktop))
		expect(path).toHaveLength(2)
		const [[x, y], [u, v]] = path
		expect(Math.hypot(x - layout.cx, y - layout.cy)).toBeCloseTo(30)
		expect(Math.hypot(u - desktop.x, v - desktop.y)).toBeCloseTo(NODE / 2 + 6)
	})

	it('goes around the name between aligned devices', () => {
		const { cx, cy } = layout
		const from = { ...desktop, x: cx, y: cy - 68 }
		const to = { ...mac, x: cx, y: cy - 158 }
		const path = points(routePath({ ...layout, nodes: [from, to] }, to, from))
		expect(path.length).toBeGreaterThan(2)
		for (const [x] of path.slice(1, -1))
			expect(Math.abs(x - cx)).toBeGreaterThanOrEqual(44)
	})

	it('takes a short detour past the hub', () => {
		const { cx, cy } = layout
		const from = { ...desktop, x: cx, y: cy - 64 }
		const to = { ...mac, x: cx, y: cy + 104 }
		const path = points(routePath({ ...layout, nodes: [from, to] }, to, from))
		expect(path.length).toBeGreaterThan(2)
		for (const [i, [x, y]] of path.entries()) {
			if (!i) continue
			const [px, py] = path[i - 1]
			for (let k = 0; k <= 20; k++) {
				expect(
					Math.hypot(x + ((px - x) * k) / 20 - cx, y + ((py - y) * k) / 20 - cy)
				).toBeGreaterThanOrEqual(30)
			}
		}
	})
})
