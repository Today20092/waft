// People: paired contacts by the person the core says each belongs to
// (`Contact.person`), and the order Send lists them in.

import type { Contact } from '@/core'

/** One person and their devices paired here (#347). */
export interface Person {
	key: string
	contacts: Contact[]
	/** Their devices this device isn't paired with, as they shared them. */
	others: Contact['others']
}

/** `contacts` by person: the one listed last comes first, and places them. */
export function groupPeople(contacts: Contact[]): Person[] {
	const people = new Map<string, Person>()
	for (const c of contacts) {
		const theirs = people.get(c.person)?.contacts ?? []
		people.delete(c.person)
		people.set(c.person, {
			key: c.person,
			contacts: [c, ...theirs],
			others: c.others,
		})
	}
	return [...people.values()]
}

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
	return contacts.flatMap((c) => {
		const theirs = contacts.filter((d) => d.person === c.person)
		const to = theirs.find((d) => d.online) ?? c
		return theirs[0] === c ? [{ to, devices: theirs }] : []
	})
}
