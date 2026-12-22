// A send's life once it leaves the selection: the Outbox entries waiting for
// offline contacts, followed across the lists the core sends, and what their
// rows on Send and in History's "Waiting to send" say. Pure: no React, no DOM.

import type {
	Contact,
	DeviceKind,
	OutboxEntry,
	OutboxId,
	TransferId,
	TransferStatus,
	WakeStage,
} from '@/core'
import type { t } from '@/i18n'
import { percent } from '@/lib/format'
import { devicesOfPerson, reachOf } from '@/lib/people'
import { IS_MOBILE } from './platform'

type Translate = typeof t

/** Whether someone is taking, or took, a link or code share. An empty file
 * moves no bytes, and a link reports none: its result says it was served. */
export const wasTaken = (share?: TransferStatus) =>
	!!share &&
	(share.done > 0 ||
		share.states.wormhole?.kind === 'transferring' ||
		share.outcome?.kind === 'completed' ||
		share.results.link?.delivery === 'served')

/** A row that follows the Outbox entry its send waits in. */
export interface Following {
	outbox?: OutboxId
	transfer?: TransferId
	/** The entry left the Outbox. */
	gone?: boolean
}

/**
 * Follows the Outbox entries sends queued. An entry only counts as gone once
 * it was seen: the list can lag the send that queued it. Fed every list the
 * core sends, not just the one rendered, it keeps each entry's last delivery
 * try: a send delivered fast can queue, deliver and leave between two renders.
 */
export class OutboxTracker {
	private readonly seen = new Set<OutboxId>()
	private readonly tries = new Map<OutboxId, TransferId>()
	/** What the core listed last: the rendered list can be the one before. */
	private latest: OutboxEntry[] = []

	/** Takes in a list the core sent. */
	observe(entries: OutboxEntry[]): void {
		this.latest = entries
		for (const e of entries) {
			this.seen.add(e.id)
			if (e.state.kind === 'delivering') this.tries.set(e.id, e.state.transfer)
			else this.tries.delete(e.id)
		}
	}

	/** Whether `id` was seen and isn't in `entries`, the list shown now. */
	left(id: OutboxId | undefined, entries: OutboxEntry[]): boolean {
		this.see(entries)
		const listed = (e: OutboxEntry) => e.id === id
		return (
			!!id &&
			this.seen.has(id) &&
			!entries.some(listed) &&
			!this.latest.some(listed)
		)
	}

	/**
	 * `row` following its entry in `entries`: the entry's own transfer while it
	 * delivers; once gone, its last try, or for a held send the end the core
	 * recorded under the entry's id. `row` itself when nothing changed.
	 */
	follow<R extends Following>(row: R, entries: OutboxEntry[]): R {
		const id = row.outbox
		const gone = this.left(id, entries)
		if (!id || row.gone || !this.seen.has(id)) return row
		const state = entries.find((e) => e.id === id)?.state
		if (!state && !gone) return row
		const next: R = !state
			? {
					...row,
					gone: true,
					transfer: row.transfer ?? this.tries.get(id) ?? id,
				}
			: {
					...row,
					transfer: state.kind === 'delivering' ? state.transfer : undefined,
				}
		return next.transfer === row.transfer && next.gone === row.gone ? row : next
	}

	private see(entries: OutboxEntry[]) {
		for (const e of entries) this.seen.add(e.id)
	}
}

/** What one Outbox entry's row says, on Send and in "Waiting to send". */
export interface OutboxRow {
	status: string
	tone: 'muted' | 'warning'
	/** Copying to a holder: how far, in percent. */
	progress?: number
	/** A holder keeps it: settled. */
	held: boolean
	/** Who has a held send, so whether Waft can be closed, when `status`
	 * doesn't say it. */
	custody?: string
	/** Its contact is being woken: the status shimmers. */
	shimmer: boolean
	/** Its files were moved or deleted: only Discard helps. */
	filesGone: boolean
	/** Stale with its files still there: "Keep trying" queues it again. */
	canKeep: boolean
	/** My own desktop "Hand to …" gives it to, while it waits here (ADR 0013). */
	handTo?: Contact
	/** My own desktop that could hold it but doesn't hold yet (#571). */
	turnOn?: Contact
	/** How many of the person's devices it may go to. */
	reach: number
}

export function outboxRow(
	entry: OutboxEntry,
	contacts: Contact[],
	t: Translate
): OutboxRow {
	const state = entry.state
	const device = contacts.find((c) => c.id === entry.contact)
	const name = device?.name ?? ''
	const reach = reachOf(
		contacts.filter((c) => !c.blocked),
		entry.contact
	)
	const holder = myHolder(contacts)
	const idle = idleDesktop(contacts)
	const filesGone = state.kind === 'stale' && !!entry.filesGone
	const row = {
		tone: 'muted' as const,
		progress:
			state.kind === 'copying' ? percent(state.done, state.total) : undefined,
		held: state.kind === 'held',
		custody: heldCustody(entry, contacts, t),
		shimmer: entry.wake === 'waking' && state.kind === 'queued',
		filesGone,
		canKeep: state.kind === 'stale' && !filesGone,
		handTo:
			holder && state.kind === 'queued' && holder.id !== entry.contact
				? holder
				: undefined,
		// A recipient on an older Waft can't open a held send.
		turnOn:
			state.kind === 'queued' && device?.seals && idle?.id !== entry.contact
				? idle
				: undefined,
		reach,
	}
	const handing =
		handOverStatus(entry, contacts, t) ?? heldStatus(entry, name, contacts, t)
	if (handing) return { ...row, status: handing }
	if (state.kind === 'delivering')
		return { ...row, status: t('outboxScreen.sendingSoon') }
	if (filesGone)
		return { ...row, status: t('outboxScreen.filesGone'), tone: 'warning' }
	if (state.kind === 'stale')
		return {
			...row,
			status: entry.notSaved
				? t('outboxScreen.notSaved', { name })
				: t('outboxScreen.stale'),
			tone: 'warning',
		}
	if (entry.note) return { ...row, status: entry.note, tone: 'warning' }
	// Tried, or about to be: not waiting for them to come back.
	if (
		entry.wake === 'none' &&
		devicesOfPerson(contacts, entry.contact).some((d) => d.online)
	)
		return { ...row, status: t('outboxScreen.retrying', { name }) }
	return {
		...row,
		status: waitingStatus(entry.wake, name, reach, device?.deviceKind, t),
		// With more devices it says it goes to the first online, no warning.
		tone: entry.wake === 'noAnswer' && reach <= 1 ? 'warning' : 'muted',
	}
}

/**
 * My own desktop that holds sends and is online now, one on this network
 * first: where "Hand to …" sends go (ADR 0013, "take sends right away").
 */
export function myHolder(contacts: Contact[] | undefined): Contact | undefined {
	const mine = (contacts ?? []).filter(
		(c) => c.kind === 'myDevice' && c.holds && c.online && !c.blocked
	)
	return mine.find((c) => c.route === 'local') ?? mine[0]
}

/**
 * On a phone: my own desktop, online now, that could hold sends while none of
 * my devices does. One tap turns it on (#571); a desktop on an older Waft
 * can't be asked, so it never says it could.
 */
export function idleDesktop(
	contacts: Contact[] | undefined
): Contact | undefined {
	if (!IS_MOBILE) return undefined
	const mine = (contacts ?? []).filter(
		(c) => c.kind === 'myDevice' && !c.blocked
	)
	if (mine.some((c) => c.holds)) return undefined
	const idle = mine.filter((c) => c.canHold && c.online)
	return idle.find((c) => c.route === 'local') ?? idle[0]
}

/**
 * What a send going to, or kept on, my own desktop says: "Copying to Office
 * PC… 40%", then "Held on Office PC · you can close Waft". `undefined` for
 * any other state, and for a contact's desktop.
 */
export function handOverStatus(
	entry: Pick<OutboxEntry, 'state' | 'note'> | undefined,
	contacts: Contact[] | undefined,
	t: Translate
): string | undefined {
	const state = entry?.state
	if (state?.kind === 'copying')
		return t('handOver.copying', {
			holder: state.holderName,
			percent: percent(state.done, state.total),
		})
	const mine = (id: string) =>
		contacts?.some((c) => c.id === id && c.kind === 'myDevice')
	if (state?.kind === 'held' && mine(state.holder))
		return heldStatus(entry, '', contacts, t)
	return undefined
}

/**
 * What a held send says: the core's note when it has one ("Couldn't reach
 * Sara from this device, so Office PC is delivering it"), else where it is
 * held, a second copy too: "Held on Office PC and Laptop · you can close
 * Waft" on my own desktops, "Held on Sam’s PC: delivers when Sara is online"
 * on a contact's. `undefined` for any other state.
 */
export function heldStatus(
	entry: Pick<OutboxEntry, 'state' | 'note'> | undefined,
	name: string,
	contacts: Contact[] | undefined,
	t: Translate
): string | undefined {
	const state = entry?.state
	if (state?.kind !== 'held') return undefined
	if (entry?.note) return entry.note
	const holder = state.holderName
	const other = state.copies?.[0]?.holderName
	const mine = contacts?.some(
		(c) => c.id === state.holder && c.kind === 'myDevice'
	)
	if (mine)
		return other
			? t('handOver.heldTwice', { holder, other })
			: t('handOver.held', { holder })
	return other
		? t('outboxScreen.heldTwice', { holder, other, name })
		: t('outboxScreen.held', { holder, name })
}

/** "You can close Waft. Sam’s PC has it.": only once a holder has the copy. */
function heldCustody(
	{ state, note }: OutboxEntry,
	contacts: Contact[],
	t: Translate
): string | undefined {
	if (state.kind !== 'held') return undefined
	const mine = contacts.some(
		(c) => c.id === state.holder && c.kind === 'myDevice'
	)
	// Its status says so already: "Held on Office PC · you can close Waft".
	if (mine && !note) return undefined
	const holder = state.holderName
	const other = state.copies?.[0]?.holderName
	return other
		? t('handOver.custodyTwice', { holder, other })
		: t('handOver.custody', { holder })
}

/**
 * What a send waiting for an offline contact says, from where the core's wake
 * of them stands (#399): "Waking Sara’s phone…", then that it didn't answer.
 * `devices` counts the person's devices it may go to.
 */
export function waitingStatus(
	wake: WakeStage,
	name: string,
	devices: number,
	kind: DeviceKind | undefined,
	t: Translate
): string {
	// Only phones and tablets give a push ID, so only they are woken.
	const device = t(
		kind === 'tablet' ? 'outboxScreen.tablet' : 'outboxScreen.phone'
	)
	if (devices > 1)
		return t(
			wake === 'waking' ? 'outboxScreen.wakingAny' : 'outboxScreen.firstOnline',
			{ name }
		)
	if (wake === 'waking') return t('outboxScreen.waking', { name, device })
	if (wake === 'noAnswer') return t('outboxScreen.noAnswer', { name, device })
	return t('outboxScreen.backOnline', { name })
}
