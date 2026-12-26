import { describe, expect, it } from 'vitest'
import type { Contact } from '@/core'
import { groupPeople, inSendOrder, onePerPerson } from './people'

const contact = (id: string, person = id, extra: Partial<Contact> = {}) =>
	({ id, person, others: [], online: false, ...extra }) as Contact

describe('people', () => {
	// Who is one person is the core's rule (`my_devices::people`).
	it('groups contacts by the person the core says they belong to', () => {
		const watch = { id: 'watch', name: 'Watch', deviceKind: 'phone' as const }
		const people = groupPeople([
			contact('phone', 'laptop', { others: [{ ...watch, holds: false }] }),
			contact('other'),
			contact('laptop', 'laptop', { others: [{ ...watch, holds: false }] }),
		])
		expect(people.map((p) => [p.key, p.contacts.map((c) => c.id)])).toEqual([
			['other', ['other']],
			['laptop', ['laptop', 'phone']],
		])
		expect(people[1]?.others.map((d) => d.id)).toEqual(['watch'])
	})

	it('can reach a person over Bluetooth and prefers their online device', () => {
		const offline = contact('watch', 'me')
		const nearby = contact('phone', 'me', { overBluetooth: true })
		const online = contact('computer', 'me', { online: true })
		expect(inSendOrder([offline, nearby])).toEqual([nearby, offline])
		expect(onePerPerson([offline, nearby])[0]?.to).toBe(nearby)
		expect(onePerPerson([offline, nearby, online])[0]?.to).toBe(online)
	})

	it('lists a person once, addressed to a device that is online', () => {
		const contacts = [
			contact('phone', 'laptop'),
			contact('mine'),
			contact('laptop', 'laptop', { online: true }),
		]
		expect(
			onePerPerson(contacts).map(({ to, devices }) => [
				to.id,
				devices.map((d) => d.id),
			])
		).toEqual([
			['laptop', ['phone', 'laptop']],
			['mine', ['mine']],
		])
	})
})
