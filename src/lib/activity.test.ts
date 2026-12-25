import { describe, expect, it } from 'vitest'
import type {
	HistoryEntry,
	OutboxEntry,
	Placed,
	Recipient,
	Transfers,
	TransferView,
} from '@/core'
import {
	activityOf,
	type Following,
	follow,
	leftOutbox,
	waitingSends,
} from './activity'

const to = (id: string): Recipient => ({ kind: 'contact', id })
const sam = to('sam')
const ana = to('ana')

const placed = (id: string, more: Partial<Placed> = {}): Placed => ({
	id,
	to: sam,
	place: 'running',
	transfer: null,
	outbox: null,
	standby: null,
	history: null,
	...more,
})
const entry = (id: string) => ({ id, contact: 'sam' }) as OutboxEntry
const view = (id: string, startedAtMs: number) =>
	({ id, startedAtMs }) as TransferView
const record = (id: string, recipients: Recipient[]) =>
	({
		id,
		recipients,
		results: Object.fromEntries(
			recipients.map((r) => [`contact:${(r as { id: string }).id}`, id])
		),
	}) as unknown as HistoryEntry

describe('follow', () => {
	const row: Following = { recipient: sam, transfer: 't' }

	it('is the row itself while the core lists nothing for it', () => {
		expect(follow(row, [])).toBe(row)
		// Another recipient of the same send is not this one.
		expect(follow(row, [placed('t', { to: ana, transfer: 't' })])).toBe(row)
	})

	it('moves to the entry that took the recipient over, then to its try', () => {
		const waits = placed('t', { place: 'waiting', outbox: 'o' })
		expect(follow(row, [waits])).toEqual({ recipient: sam, outbox: 'o' })
		const goes = { ...waits, transfer: 'try' }
		expect(follow(row, [goes])).toEqual({
			recipient: sam,
			outbox: 'o',
			transfer: 'try',
		})
	})

	it('finds a queued send by its entry, whoever the core names', () => {
		const left = placed('other', {
			to: ana,
			place: 'left',
			outbox: 'o',
			transfer: 'try',
		})
		expect(follow({ recipient: sam, outbox: 'o' }, [left])).toEqual({
			recipient: sam,
			outbox: 'o',
			transfer: 'try',
			gone: true,
		})
		expect(leftOutbox([left], 'o')).toBe(true)
		expect(leftOutbox([{ ...left, place: 'waiting' }], 'o')).toBe(false)
		expect(leftOutbox([left], undefined)).toBe(false)
	})

	it('names the standby copy beside the offer', () => {
		const beside = placed('t', { transfer: 't', standby: 'copy' })
		expect(follow(row, [beside]).standby).toBe('copy')
	})
})

describe('activityOf', () => {
	it('shows each row from the record it names, newest transfer first', () => {
		const transfers: Transfers = { a: view('a', 1), b: view('b', 2) }
		const bad = record('bad', [sam])
		const activity = activityOf({
			placed: [
				placed('a', { transfer: 'a' }),
				placed('a', { transfer: 'a', to: ana }),
				placed('b', { transfer: 'b' }),
				placed('c', { transfer: 'c', place: 'asking' }),
				placed('w', { place: 'waiting', outbox: 'w' }),
				placed('s', { place: 'stuck', outbox: 's' }),
				placed('gone', { place: 'left', outbox: 'gone' }),
				placed('bad', { place: 'attention', history: 'bad' }),
				placed('done', { place: 'completed', history: 'done' }),
			],
			transfers: { ...transfers, c: view('c', 3) },
			outbox: [entry('w'), entry('s')],
			records: [record('done', [sam, ana]), bad],
		})
		const ids = Object.fromEntries(
			Object.entries(activity).map(([place, rows]) => [
				place,
				(rows as { id: string }[]).map((r) => r.id),
			])
		)
		expect(ids).toEqual({
			running: ['b', 'a'],
			waiting: ['w'],
			asking: ['c'],
			offers: [],
			stuck: ['s'],
			attention: ['bad'],
			completed: ['done'],
		})
		// Ana is under way elsewhere: the row is about Sam alone.
		expect(activity.completed[0]?.recipients).toEqual([sam])
		expect(activity.completed[0]?.results).toEqual({ 'contact:sam': 'done' })
		// Everyone it names: the record as it is.
		expect(activity.attention[0]).toBe(bad)
	})

	it('skips a row whose record this screen has not been sent yet', () => {
		const activity = activityOf({
			placed: [placed('t', { transfer: 't' })],
			transfers: {},
		})
		expect(activity.running).toEqual([])
	})
})

describe('waitingSends', () => {
	it('lists the entries the core placed, not one that left', () => {
		const rows = [
			placed('a', { place: 'waiting', outbox: 'a' }),
			placed('b', { place: 'running', outbox: 'b', transfer: 't' }),
			placed('gone', { place: 'left', outbox: 'gone' }),
		]
		// A standby copy has no row of its own.
		const outbox = ['a', 'b', 'gone', 'beside'].map(entry)
		expect(waitingSends(rows, outbox).map((e) => e.id)).toEqual(['a', 'b'])
		expect(waitingSends(undefined, outbox)).toEqual([])
	})
})
