import { describe, expect, it } from 'vitest'
import type { Contact, OutboxEntry } from '@/core'
import { t } from '@/i18n'
import {
	handOverStatus,
	heldStatus,
	outboxRoute,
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

const sara = {
	id: 'sara',
	name: 'Sara',
	kind: 'person',
	deviceKind: 'phone',
	holds: false,
	blocked: false,
	devices: [],
	reach: ['sara'],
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
	reach: ['office'],
	// The core's pick for "Hand to …" (`my_devices::my_holders`).
	handTo: true,
} as unknown as Contact

describe('outboxRoute (#835)', () => {
	const stops = (
		state: OutboxEntry['state'],
		extra: Partial<OutboxEntry> = {}
	) =>
		outboxRoute(entry(state, extra), [sara, office], t).map(
			(s) => `${s.name}: ${s.note} (${s.at})`
		)
	const copying = {
		kind: 'copying',
		holder: 'office',
		holderName: 'Office PC',
		done: 40,
		total: 100,
	} as const
	const heldOn = (copies: { holder: string; holderName: string }[] = []) =>
		({ ...held(copies), holder: 'office', holderName: 'Office PC' }) as const

	it('draws a queued send on this device, with them still to come', () => {
		expect(stops({ kind: 'queued' })).toEqual([
			'This device: Waiting here (now)',
			'Sara: Not yet (ahead)',
		])
	})

	it('puts the holder between, and moves "now" to it once it holds', () => {
		expect(stops(copying)).toEqual([
			'This device: Copying (now)',
			'Office PC: 40% (ahead)',
			'Sara: Not yet (ahead)',
		])
		expect(stops(heldOn())).toEqual([
			'This device: Sent (passed)',
			'Office PC: Holding it (now)',
			'Sara: Not yet (ahead)',
		])
		expect(stops(heldOn([{ holder: 'laptop', holderName: 'Laptop' }]))[1]).toBe(
			'Office PC: Holding it, with Laptop (now)'
		)
	})

	it('shows the copy’s ring on the holder, and its own face', () => {
		const [, holder] = outboxRoute(entry(copying), [sara, office], t)
		expect(holder).toMatchObject({ progress: 40, face: { name: 'Office PC' } })
	})

	it('says it is sending, or that it stopped and needs a look', () => {
		expect(stops({ kind: 'delivering', transfer: 't' })[0]).toBe(
			'This device: Sending now (now)'
		)
		const [here] = outboxRoute(entry({ kind: 'stale' }), [sara], t)
		expect(here).toMatchObject({ note: 'Stopped', at: 'now', warning: true })
	})

	it('has one stop that is now, whatever the state', () => {
		for (const state of [
			{ kind: 'queued' },
			copying,
			heldOn(),
			{ kind: 'delivering', transfer: 't' },
			{ kind: 'stale' },
		] as OutboxEntry['state'][])
			expect(
				outboxRoute(entry(state), [], t).filter((s) => s.at === 'now')
			).toHaveLength(1)
	})
})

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
