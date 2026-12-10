import { describe, expect, it } from 'vitest'
import type { Contact } from '@/core'
import { routePath } from './DevicesMap'
import {
	devicesOfPerson,
	groupPeople,
	layoutOrbit,
	MAX_NODES,
	NODE,
	reachOf,
} from './devicesMap.logic'

const contact = (id: string, extra: Partial<Contact> = {}): Contact => ({
	id,
	name: id,
	kind: 'person',
	blocked: false,
	pairedAtMs: 0,
	acceptedDropFolders: [],
	saveDir: null,
	seals: true,
	holds: false,
	holdsForContacts: false,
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
	...extra,
})

const shared = (id: string, holds = false) => ({
	id,
	name: id,
	deviceKind: 'computer' as const,
	holds,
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
			devices: [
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

	it('treats contacts that share each other’s devices as one person', () => {
		const people = groupPeople([
			contact('phone', { devices: [shared('laptop')] }),
			contact('laptop', { devices: [shared('phone')] }),
			contact('other'),
		])
		expect(people.map((p) => p.contacts.map((c) => c.id).sort())).toEqual([
			['laptop', 'phone'],
			['other'],
		])
		expect(people[0]?.others).toEqual([])
	})

	it('takes no one’s word alone: only both listing each other is one person', () => {
		// Mallory claims Sam's laptop; the laptop doesn't list it back.
		const people = groupPeople([
			contact('mallory', { devices: [shared('laptop')] }),
			contact('laptop'),
		])
		expect(people.map((p) => p.contacts.map((c) => c.id))).toEqual([
			['mallory'],
			['laptop'],
		])
		// Nor is the paired laptop one of Mallory's unpaired devices.
		expect(people[0]?.others).toEqual([])
	})

	it('badges a person whose paired desktop holds for its owner', () => {
		const layout = layoutOrbit({
			contacts: [
				contact('phone', { devices: [shared('pc')] }),
				contact('pc', { holds: true, devices: [shared('phone')] }),
			],
			width: 360,
		})
		expect(layout.nodes.map((n) => [n.key, n.holds])).toEqual([
			['person:pc', true],
		])
	})

	it('sends to a person’s paired devices, but my own devices alone', () => {
		const laptop = {
			id: 'laptop',
			name: 'L',
			deviceKind: 'computer' as const,
			holds: false,
		}
		const contacts = [
			contact('phone', { devices: [laptop] }),
			contact('laptop', { devices: [shared('phone')] }),
			contact('mine', { kind: 'myDevice', devices: [laptop] }),
		]
		expect(
			devicesOfPerson(contacts, 'laptop')
				.map((c) => c.id)
				.sort()
		).toEqual(['laptop', 'phone'])
		expect(devicesOfPerson(contacts, 'mine').map((c) => c.id)).toEqual(['mine'])
	})

	it('counts the devices a send may reach, not the ones only holding for them', () => {
		const contacts = [
			contact('phone', { devices: [shared('desk', true)] }),
			contact('desk', { holds: true, devices: [shared('phone')] }),
		]
		expect(reachOf(contacts, 'phone')).toBe(1)
		// Sent to the holding desk itself: it counts.
		expect(reachOf(contacts, 'desk')).toBe(2)
	})
})

describe('held send route', () => {
	it('starts and ends clear of both faces and runs outside the rings', () => {
		const a = { x: 200, y: 100 }
		const b = { x: 80, y: 80 }
		const d = routePath([150, 150], 1, 100, a, b)
		const nums = d.match(/-?\d+/g)?.map(Number) ?? []
		const [sx = 0, sy = 0, cx1 = 0, cy1 = 0] = nums
		const [tx = 0, ty = 0] = nums.slice(-2)
		expect(Math.hypot(sx - a.x, sy - a.y)).toBeGreaterThanOrEqual(NODE / 2)
		expect(Math.hypot(tx - b.x, ty - b.y)).toBeGreaterThanOrEqual(NODE / 2)
		expect(Math.hypot(cx1 - 150, cy1 - 150)).toBeGreaterThan(100)
	})
})
