import { describe, expect, it } from 'vitest'
import type {
	HistoryEntry,
	OutboxEntry,
	Recipient,
	Transfers,
	TransferView,
} from '@/core'
import { placeActivity } from './activity'
import { originOf } from './recovery'

const to = (id: string): Recipient => ({ kind: 'contact', id })
const view = (id: string, more: object = {}) =>
	({ id, startedAtMs: 0, outcome: null, ...more }) as TransferView
const live = (...views: TransferView[]): Transfers =>
	Object.fromEntries(views.map((v) => [v.id, v]))
const entry = (id: string, state: object, more: object = {}) =>
	({ id, contact: 'ana', items: [], state, ...more }) as unknown as OutboxEntry
const record = (id: string, more: object = {}) =>
	({
		id,
		recipients: [to('sam')],
		results: { 'contact:sam': { delivery: 'delivered', items: null } },
		queued: [],
		retries: { to: [], running: [], rows: [] },
		needsAttention: false,
		...more,
	}) as unknown as HistoryEntry
/** A send Sam got and Ana waits for, in Outbox entry `o1`. */
const mixed = (more: object = {}) =>
	record('two', {
		recipients: [to('sam'), to('ana')],
		results: {
			'contact:sam': { delivery: 'delivered', items: null },
			'contact:ana': { delivery: 'queued', items: null },
		},
		queued: [[to('ana'), 'o1']],
		...more,
	})

/** Each place's ids, empty places left out. */
const places = (input: Parameters<typeof placeActivity>[0]) =>
	Object.fromEntries(
		Object.entries(placeActivity(input))
			.filter(([, list]) => list.length)
			.map(([place, list]) => [place, list.map((x: { id: string }) => x.id)])
	)

it('resolves a queued standby copy through its retry to the original send', () => {
	const retry = record('retry', { queued: [[to('sam'), 'copy']] })
	const original = record('original', { retries: { rows: ['retry'] } })
	expect(originOf([record('copy'), retry, original], 'copy')).toBe(original)
})

describe('placeActivity', () => {
	it('puts each kind of work in its place', () => {
		expect(
			places({
				transfers: live(
					view('old', { startedAtMs: 1 }),
					view('new', { startedAtMs: 2 }),
					view('ask'),
					view('done', { outcome: { kind: 'completed' } })
				),
				conflicts: [{ transfer: 'ask', names: ['a.txt'] }] as never,
				outbox: [
					entry('q', { kind: 'queued' }),
					entry('h', { kind: 'held' }),
					entry('s', { kind: 'stale' }),
					entry('beside', { kind: 'queued' }, { alongside: 'old' }),
				],
				records: [record('bad', { needsAttention: true }), record('ok')],
			})
		).toEqual({
			running: ['new', 'old'],
			waiting: ['q', 'h'],
			asking: ['ask'],
			stuck: ['s'],
			attention: ['bad'],
			completed: ['ok'],
		})
	})

	it('shows another attempt once, in progress, and leaves the rest of its send', () => {
		const ana = { 'contact:ana': { delivery: 'failed', items: null } }
		const sent = (retries: object, results: object = ana) =>
			mixed({
				queued: [],
				results: { ...mixed().results, ...results },
				retries: { to: [], running: [], rows: [], ...retries },
			})
		const during = {
			transfers: live(view('t2')),
			records: [sent({ running: [to('ana')] })],
		}
		expect(places(during)).toEqual({ running: ['t2'], completed: ['two'] })
		expect(placeActivity(during).completed[0]?.recipients).toEqual([to('sam')])
		// Ended: its own row is told by the send's.
		const after = placeActivity({
			transfers: {},
			records: [record('t2'), sent({ rows: ['t2'] })],
		})
		expect(after.completed.map((r) => [r.id, r.recipients.length])).toEqual([
			['two', 2],
		])
	})

	it('follows a queued send to its end without showing it twice', () => {
		const delivering = entry('o1', { kind: 'delivering', transfer: 't1' })
		// Waiting, then going out as its own transfer.
		expect(
			places({ transfers: {}, outbox: [entry('o1', { kind: 'queued' })] })
		).toEqual({ waiting: ['o1'] })
		expect(
			places({ transfers: live(view('t1')), outbox: [delivering] })
		).toEqual({ running: ['t1'] })
		// The list that names the transfer can come before the transfer does.
		expect(places({ transfers: {}, outbox: [delivering] })).toEqual({
			waiting: ['o1'],
		})
		// Its record comes before the events that end the other two.
		expect(
			places({
				transfers: live(view('t1')),
				outbox: [delivering],
				records: [record('t1')],
			})
		).toEqual({ completed: ['t1'] })
	})

	it('shows only who it reached as completed while someone still waits', () => {
		const outbox = [entry('o1', { kind: 'queued' })]
		const { completed, waiting } = placeActivity({
			transfers: {},
			outbox,
			records: [mixed()],
		})
		expect(waiting.map((e) => e.id)).toEqual(['o1'])
		expect(completed[0].recipients).toEqual([to('sam')])
		expect(Object.keys(completed[0].results)).toEqual(['contact:sam'])
		// Nobody has it yet: the waiting card is all there is.
		const onlyAna = mixed({ recipients: [to('ana')] })
		expect(places({ transfers: {}, outbox, records: [onlyAna] })).toEqual({
			waiting: ['o1'],
		})
	})

	it('says a queued recipient’s end once, on the send it came from', () => {
		const ended = mixed({ queued: [[to('ana'), 't9']] })
		expect(
			places({ transfers: {}, outbox: [], records: [record('t9'), ended] })
		).toEqual({ completed: ['two'] })
	})
})
