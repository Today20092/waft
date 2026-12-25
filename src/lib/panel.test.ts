import { expect, test } from 'vitest'
import type { Contact, OutboxEntry, RecipientState, TransferView } from '@/core'
import { canStop, panelPeople } from './panel'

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
				endedAtMs: 21,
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

test('how a send ended shows only if it ended while the panel was open', () => {
	const ended = (endedAtMs: number, state: RecipientState['kind']) =>
		show(
			[contact('phone')],
			[
				send('a', 'phone', state, {
					startedAtMs: 1,
					endedAtMs,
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

test('each person of a send to several shows their own part', () => {
	const both = send('a', 'phone', 'transferring', {
		recipients: ['phone', 'sam'].map((id) => ({ kind: 'contact', id })),
		states: {
			'contact:phone': { kind: 'transferring' },
			'contact:sam': { kind: 'declined' },
		},
	})
	const [phone, sam] = show([contact('phone'), contact('sam')], [both])
	expect(phone?.activity?.kind).toBe('moving')
	expect(sam?.activity?.kind).toBe('declined')
	// Nobody there said no: told apart from a failure, and from a no (#773).
	const [, unanswered] = show(
		[contact('phone'), contact('sam')],
		[
			{
				...both,
				states: {
					...both.states,
					'contact:sam': { kind: 'failed', error: { kind: 'noAnswer' } },
				},
			},
		]
	)
	expect(unanswered?.activity?.kind).toBe('noAnswer')
	// Stopping it would stop the other one's too.
	expect(phone && canStop(phone)).toBe(false)
	const [alone] = show([contact('phone')], [send('b', 'phone', 'transferring')])
	expect(alone && canStop(alone)).toBe(true)
})

test('an offer turned down here is no news, a receive that failed is', () => {
	const received = (outcome: string) =>
		show(
			[contact('phone')],
			[
				send('a', 'phone', 'waiting', {
					direction: 'receive',
					states: {},
					endedAtMs: 9,
					outcome: { kind: outcome } as TransferView['outcome'],
				}),
			]
		)[0]?.activity?.kind
	expect(received('declined')).toBeUndefined()
	expect(received('failed')).toBe('failed')
	expect(received('completed')).toBe('done')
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
