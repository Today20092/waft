import { describe, expect, it } from 'vitest'
import type { Contact, OutboxEntry } from '@/core'
import { t } from '@/i18n'
import {
	handOverStatus,
	heldStatus,
	OutboxTracker,
	outboxRow,
} from './send-lifecycle'

const desk = { id: 'desk', kind: 'myDevice' } as Contact
const held = (copies: { holder: string; holderName: string }[] = []) =>
	({
		kind: 'held',
		holder: 'desk',
		holderName: 'Desktop',
		root: 'r',
		copies,
	}) as const

describe('a send held on my own desktop (ADR 0013)', () => {
	it('names both holders when a second copy is kept', () => {
		const state = held([{ holder: 'laptop', holderName: 'Laptop' }])
		expect(handOverStatus({ state, note: null }, [desk], t)).toBe(
			'Held on Desktop and Laptop · you can close Waft'
		)
	})

	it('says what the core noted: unreachable here, or still waking them', () => {
		for (const note of [
			'Couldn’t reach Sara from this device, so Desktop is delivering it',
			'Held on Desktop · Desktop keeps waking Sara',
		])
			expect(handOverStatus({ state: held(), note }, [desk], t)).toBe(note)
	})

	it('names a contact’s holder with who it waits for', () => {
		const state = held([{ holder: 'b', holderName: 'Sam’s PC' }])
		expect(handOverStatus({ state, note: null }, [], t)).toBeUndefined()
		expect(heldStatus({ state, note: null }, 'Sara', [], t)).toBe(
			'Held on Desktop and Sam’s PC: delivers when Sara is online'
		)
	})

	it('shows how far a copy to the desktop got', () => {
		const state = {
			kind: 'copying',
			holder: 'desk',
			holderName: 'Desktop',
			done: 40,
			total: 100,
		} as const
		expect(handOverStatus({ state, note: null }, [desk], t)).toBe(
			'Copying to Desktop… 40%'
		)
	})
})

const entry = (
	state: OutboxEntry['state'],
	extra: Partial<OutboxEntry> = {}
): OutboxEntry =>
	({
		id: 'a',
		contact: 'sara',
		items: [],
		state,
		note: null,
		wake: 'none',
		...extra,
	}) as OutboxEntry
const queued = entry({ kind: 'queued' })
const delivering = entry({ kind: 'delivering', transfer: 't1' })

describe('OutboxTracker', () => {
	it('doesn’t call an entry gone before the list has shown it', () => {
		const tracker = new OutboxTracker()
		const row = { outbox: 'a' }
		expect(tracker.follow(row, [])).toBe(row)
		expect(tracker.left('a', [])).toBe(false)
		expect(tracker.left(undefined, [])).toBe(false)
	})

	it('follows queued, then its delivery try, then gone with that try', () => {
		const tracker = new OutboxTracker()
		let row: { outbox: string; transfer?: string; gone?: boolean } = {
			outbox: 'a',
		}
		tracker.observe([queued])
		expect(tracker.follow(row, [queued])).toBe(row)
		tracker.observe([delivering])
		row = tracker.follow(row, [delivering])
		expect(row).toEqual({ outbox: 'a', transfer: 't1' })
		// A failed try puts it back in the queue: the row drops that try.
		tracker.observe([queued])
		row = tracker.follow(row, [queued])
		expect(row.transfer).toBeUndefined()
		tracker.observe([delivering])
		tracker.observe([])
		row = tracker.follow(row, [])
		expect(row).toEqual({ outbox: 'a', transfer: 't1', gone: true })
		expect(tracker.left('a', [])).toBe(true)
		// Gone stays gone.
		expect(tracker.follow(row, [queued])).toBe(row)
	})

	it('doesn’t call an entry gone while only the rendered list lags', () => {
		const tracker = new OutboxTracker()
		const row = { outbox: 'a' }
		// The core listed it, but the screen still compares with the list before.
		tracker.observe([queued])
		expect(tracker.follow(row, [])).toBe(row)
		expect(tracker.left('a', [])).toBe(false)
	})

	it('keeps a try the rendered list never showed', () => {
		const tracker = new OutboxTracker()
		tracker.observe([queued])
		tracker.observe([delivering])
		tracker.observe([])
		expect(tracker.follow({ outbox: 'a' }, [])).toEqual({
			outbox: 'a',
			transfer: 't1',
			gone: true,
		})
	})

	it('names a held send’s end by the entry’s id', () => {
		const tracker = new OutboxTracker()
		tracker.observe([queued])
		tracker.observe([])
		expect(tracker.follow({ outbox: 'a' }, [])).toEqual({
			outbox: 'a',
			transfer: 'a',
			gone: true,
		})
	})
})

const sara = {
	id: 'sara',
	name: 'Sara',
	kind: 'person',
	deviceKind: 'phone',
	holds: false,
	blocked: false,
	devices: [],
} as unknown as Contact
const office = {
	id: 'office',
	name: 'Office PC',
	kind: 'myDevice',
	holds: true,
	online: true,
	blocked: false,
	route: 'local',
	devices: [],
} as unknown as Contact

describe('outboxRow', () => {
	it('offers my desktop for a queued send, not for one to that desktop', () => {
		expect(outboxRow(queued, [sara, office], t).handTo).toBe(office)
		expect(
			outboxRow(entry({ kind: 'queued' }, { contact: 'office' }), [office], t)
				.handTo
		).toBeUndefined()
		expect(outboxRow(queued, [sara], t).handTo).toBeUndefined()
	})

	it('says the files are gone, with no retry and no hand-over', () => {
		const row = outboxRow(
			entry({ kind: 'stale' }, { filesGone: true }),
			[sara, office],
			t
		)
		expect(row).toMatchObject({
			status: "The file was moved or deleted, so this can't be sent again",
			tone: 'warning',
			filesGone: true,
			canKeep: false,
			handTo: undefined,
		})
	})

	it('says their device could not save it, with Keep trying', () => {
		const row = outboxRow(
			entry({ kind: 'stale' }, { notSaved: true }),
			[sara],
			t
		)
		expect(row).toMatchObject({
			status: "Sara's device couldn't save it. It may be out of space.",
			tone: 'warning',
			canKeep: true,
		})
	})

	it('offers Keep trying for a send that waited a week', () => {
		expect(outboxRow(entry({ kind: 'stale' }), [sara], t)).toMatchObject({
			status: 'Waited a week. Still send?',
			canKeep: true,
			filesGone: false,
		})
	})

	it('shows a copy to my desktop’s progress, and a held one as settled', () => {
		const copying = outboxRow(
			entry({
				kind: 'copying',
				holder: 'office',
				holderName: 'Office PC',
				done: 40,
				total: 100,
			}),
			[sara, office],
			t
		)
		expect(copying).toMatchObject({
			progress: 40,
			held: false,
			status: 'Copying to Office PC… 40%',
		})
		const held = outboxRow(
			entry({
				kind: 'held',
				holder: 'b',
				holderName: 'Sam’s PC',
				root: 'r',
				copies: [],
			}),
			[sara],
			t
		)
		expect(held).toMatchObject({
			held: true,
			status: 'Held on Sam’s PC: delivers when Sara is online',
			custody: 'You can close Waft. Sam’s PC has it.',
		})
		expect(copying.custody).toBeUndefined()
	})

	it('says who has a held send when the core’s note is its status', () => {
		const note = 'Held on Office PC · Office PC keeps waking Sara'
		const state = {
			kind: 'held' as const,
			holder: 'office',
			holderName: 'Office PC',
			root: 'r',
			copies: [{ holder: 'laptop', holderName: 'Laptop' }],
		}
		const row = outboxRow(entry(state, { note }), [sara, office], t)
		expect(row).toMatchObject({
			status: note,
			custody: 'You can close Waft. Office PC and Laptop have it.',
		})
		// Said once when the status has it.
		expect(outboxRow(entry(state), [sara, office], t).custody).toBeUndefined()
	})

	it('says it keeps trying once its recipient is online', () => {
		const online = { ...sara, online: true }
		expect(outboxRow(queued, [online], t).status).toBe(
			'Sara is online. Waft keeps trying to send it.'
		)
	})

	it('shimmers while waking, and warns when one device didn’t answer', () => {
		expect(
			outboxRow(entry({ kind: 'queued' }, { wake: 'waking' }), [sara], t)
		).toMatchObject({ shimmer: true, tone: 'muted' })
		expect(
			outboxRow(entry({ kind: 'queued' }, { wake: 'noAnswer' }), [sara], t)
		).toMatchObject({ shimmer: false, tone: 'warning', reach: 1 })
	})

	it('says a holder’s note on a send back in the queue', () => {
		const note = 'Desktop is full, kept on this device instead'
		expect(
			outboxRow(entry({ kind: 'queued' }, { note }), [sara], t)
		).toMatchObject({ status: note, tone: 'warning' })
	})
})
