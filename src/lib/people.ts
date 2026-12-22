// People: paired contacts grouped by who they belong to, and what a send
// to one of them reaches.

import type { Contact, DeviceKind } from '@/core'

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

/** Favourites, then my own devices, then who is online. */
export const inSendOrder = (contacts: Contact[]) =>
	contacts
		.filter((c) => !c.blocked)
		.sort(
			(a, b) =>
				Number(b.favorite) - Number(a.favorite) ||
				Number(b.kind === 'myDevice') - Number(a.kind === 'myDevice') ||
				Number(b.online) - Number(a.online)
		)

/** Each person once, addressed to a device that is online, if any is. */
export function onePerPerson(contacts: Contact[]) {
	const people = groupPeople(contacts.filter((c) => c.kind === 'person'))
	return contacts.flatMap((c) => {
		const person = people.find((p) => p.contacts.includes(c))
		const theirs = contacts.filter((d) =>
			person ? person.contacts.includes(d) : d === c
		)
		const to = theirs.find((d) => d.online) ?? c
		return theirs[0] === c ? [{ to, devices: theirs }] : []
	})
}
