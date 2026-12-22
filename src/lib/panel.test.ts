import { expect, test } from 'vitest'
import type { Contact, OutboxEntry, RecipientState, TransferView } from '@/core'
import { panelPeople } from './panel'

const contact = (id: string, more: Partial<Contact> = {}) =>
	({
		id,
		name: id,
		kind: 'person',
		online: true,
		blocked: false,
		favorite: false,
		devices: [],
		...more,
	}) as unknown as Contact
const send = (
	id: string,
	to: string,
	state: RecipientState['kind'],
	more: Partial<TransferView> = {}
) =>
	({
		id,
		direction: 'send',
		items: [],
		recipients: [{ kind: 'contact', id: to }],
		states: { [`contact:${to}`]: { kind: state } },
		progress: {},
		done: 0,
		total: 100,
		outcome: null,
		startedAtMs: 10,
		...more,
	}) as unknown as TransferView
const show = (
	contacts: Contact[],
	transfers: TransferView[] = [],
	more: { outbox?: OutboxEntry[]; query?: string } = {}
) =>
	panelPeople({
		contacts,
		transfers: Object.fromEntries(transfers.map((t) => [t.id, t])),
		query: '',
		since: 5,
		...more,
	})

test('lists favourites, my devices, then who is online, without the blocked', () => {
	const people = show([
		contact('away', { online: false }),
		contact('here'),
		contact('laptop', { kind: 'myDevice', online: false }),
		contact('best', { favorite: true }),
		contact('blocked', { blocked: true }),
	])
	expect(people.map((p) => p.to.id)).toEqual(['best', 'laptop', 'here', 'away'])
})

test("a person's devices are one row, found by any of their names", () => {
	const shares = (id: string) =>
		[{ id, name: id }] as unknown as Contact['devices']
	const contacts = [
		contact('Sara', { online: false, devices: shares('Sara’s laptop') }),
		contact('Sara’s laptop', { devices: shares('Sara') }),
	]
	const found = show(contacts, [], { query: ' SARA ' })
	expect(found.map((p) => p.to.id)).toEqual(['Sara’s laptop'])
	expect(found[0]?.devices).toHaveLength(2)
	expect(show(contacts, [], { query: 'omar' })).toEqual([])
})

test('a send under way shows before one that ended, with its progress', () => {
	const [phone] = show(
		[contact('phone')],
		[
			send('new', 'phone', 'done', {
				outcome: { kind: 'completed' },
				startedAtMs: 20,
			}),
			send('old', 'phone', 'transferring', {
				progress: { 'contact:phone': { done: 63, total: 100 } },
			}),
		]
	)
	expect(phone?.activity).toMatchObject({
		kind: 'moving',
		percent: 63,
		view: { id: 'old' },
	})
})

test('how a send ended shows only if it began while the panel was open', () => {
	const ended = (startedAtMs: number, state: RecipientState['kind']) =>
		show(
			[contact('phone')],
			[
				send('a', 'phone', state, {
					startedAtMs,
					outcome: { kind: 'declined' } as TransferView['outcome'],
				}),
			]
		)[0]?.activity?.kind
	expect(ended(6, 'declined')).toBe('declined')
	expect(ended(4, 'declined')).toBeUndefined()
})

test('what they want to send here is an offer, not a send', () => {
	const offer = send('a', 'phone', 'waiting', {
		direction: 'receive',
		states: {},
	})
	expect(show([contact('phone')], [offer])[0]?.activity?.kind).toBe('offered')
})

test('a send that waits for the device says so', () => {
	const entry = {
		id: 'e',
		contact: 'phone',
		state: { kind: 'queued' },
		alongside: null,
	} as unknown as OutboxEntry
	const [phone, other] = show([contact('phone'), contact('other')], [], {
		outbox: [entry],
	})
	expect(phone?.activity).toEqual({ kind: 'waiting', entry })
	expect(other?.activity).toBeNull()
})
