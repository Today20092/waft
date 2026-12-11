import { describe, expect, it } from 'vitest'
import type { Contact } from '@/core'
import { devicesOfPerson, groupPeople, reachOf } from './people'

const contact = (id: string, extra: Partial<Contact> = {}) =>
	({ id, kind: 'person', holds: false, devices: [], ...extra }) as Contact

const shared = (id: string, holds = false) => ({
	id,
	name: id,
	deviceKind: 'computer' as const,
	holds,
})

describe('people', () => {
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
