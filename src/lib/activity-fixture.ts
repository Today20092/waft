// For tests and the gallery only: the Activity a fake core says for the lists
// it was given. Each transfer, Outbox entry and record gets the place it has
// by itself, and a record leaves out whoever it says is still under way. How
// the three lists overlap otherwise, and the order they change in, is the
// core's to decide and is tested there (`crates/waft-core/src/activity.rs`).
// A test about that states its rows with `listActivity` and `activity` events.
// `activity.cases.json` holds this and `place` to the same rows.
//
// A fake contact or record that leaves out what the core says of it gets what
// the core says of one by itself: a device alone, a row for its own id with
// nothing left to do. Who is one person, what a send reaches and what is next
// are the core's rules: a test about them states those fields.

import type { WaftClient } from '@/core/client'
import { recipientKey } from '@/core/transfers'
import type {
	Contact,
	CoreEvent,
	HistoryEntry,
	OutboxEntry,
	Placed,
	Recipient,
	TransferStatus,
} from '@/core/types'

interface Lists {
	transfers?: TransferStatus[]
	outbox?: OutboxEntry[]
	records?: HistoryEntry[]
	/** Transfers stopped on a name conflict. */
	asking?: string[]
}

const row = (id: string, to: Recipient, more: Partial<Placed>): Placed => ({
	id,
	to,
	place: 'running',
	transfer: null,
	outbox: null,
	standby: null,
	history: null,
	...more,
})

/** Rows for `lists`, each item where it is by itself. */
export function placedFrom({
	transfers = [],
	outbox = [],
	records = [],
	asking = [],
}: Lists): Placed[] {
	const live = transfers.filter((t) => !t.outcome)
	const running = (id: string) => (asking.includes(id) ? 'asking' : 'running')
	const tryOf = ({ state }: OutboxEntry) =>
		state.kind === 'delivering' ? state.transfer : null
	const sends = outbox.filter((e) => !e.alongside)
	return [
		...live
			.filter((t) => !sends.some((e) => tryOf(e) === t.id))
			.flatMap((t) =>
				(t.recipients ?? []).map((to) =>
					row(t.id, to, {
						place: running(t.id),
						transfer: t.id,
						standby:
							outbox.find(
								(e) =>
									e.alongside === t.id &&
									recipientKey({ kind: 'contact', id: e.contact }) ===
										recipientKey(to)
							)?.id ?? null,
					})
				)
			),
		...sends.map((e) => {
			const trying = tryOf(e)
			// The send whose record says its recipient waits in this entry.
			const from =
				records.find((r) => r.queued?.some(([, id]) => id === e.id))?.id ?? null
			return row(
				from ?? e.id,
				{ kind: 'contact', id: e.contact },
				{
					history: from,
					place:
						e.state.kind === 'stale'
							? 'stuck'
							: trying && live.some((t) => t.id === trying)
								? running(trying)
								: 'waiting',
					transfer: trying,
					outbox: e.id,
				}
			)
		}),
		...records.flatMap((r) =>
			// A fake record may be a few fields only.
			(r.recipients ?? []).filter(settled(r, outbox)).map((to) =>
				row(r.id, to, {
					place: r.needsAttention ? 'attention' : 'completed',
					transfer: r.id,
					history: r.id,
				})
			)
		),
	]
}

/** Whether `r` says `to` neither waits in the Outbox nor is tried again. */
const settled = (r: HistoryEntry, outbox: OutboxEntry[]) => (to: Recipient) => {
	const same = (other: Recipient) => recipientKey(other) === recipientKey(to)
	const waits = r.queued?.some(
		([who, id]) => same(who) && outbox.some((e) => e.id === id)
	)
	return !waits && !r.retries?.running.some(same)
}

/**
 * `client`, a fake core, saying the Activity of its own lists: at the start,
 * and again after each list it sends. One that has `listActivity` says its
 * own.
 */
export function withActivity<C extends object>(client: C): C {
	const known = wrapped.get(client)
	if (known) return known as C
	const fake = wrap(client)
	wrapped.set(client, fake)
	return fake
}

const wrapped = new WeakMap<object, object>()

const alone = (c: Partial<Contact> & Pick<Contact, 'id'>) =>
	({
		person: c.id,
		others: [],
		reach: [c.id],
		handTo: false,
		...c,
	}) as Contact
const own = (r: Partial<HistoryEntry> & Pick<HistoryEntry, 'id'>) =>
	({ next: {}, standsFor: [r.id], ...r }) as HistoryEntry
/** `event` with its contacts or records as a core would send them. */
const whole = (event: CoreEvent): CoreEvent =>
	event.kind === 'contacts'
		? { ...event, data: event.data.map(alone) }
		: event.kind === 'history'
			? { ...event, data: event.data.map(own) }
			: event

function wrap<C extends object>(fake: C): C {
	// Test fakes are loose: only the lists they have are read.
	const client = fake as Partial<WaftClient>
	const lists: Lists = {}
	const listHistory = async () =>
		((await client.listHistory?.()) ?? []).map(own)
	const load = async () => ({
		transfers: (await client.listTransfers?.()) ?? [],
		outbox: (await client.listOutbox?.()) ?? [],
		records: await listHistory(),
		asking: ((await client.questions?.())?.conflicts ?? []).map(
			(c) => c.transfer
		),
	})
	// What it listed when it started, for the lists no event has replaced.
	let base: Lists = {}
	const loaded = load().then((l) => {
		base = l
	})
	const now = () => placedFrom({ ...base, ...lists })
	return {
		...fake,
		...(client.listContacts && {
			listContacts: async () => (await client.listContacts?.())?.map(alone),
		}),
		...(client.listHistory && { listHistory }),
		...(!client.listActivity && { listActivity: () => loaded.then(now) }),
		onEvent: (listener: (event: CoreEvent) => void) =>
			client.onEvent?.((sent) => {
				const event = whole(sent)
				listener(event)
				if (client.listActivity) return
				if (event.kind === 'transfers') lists.transfers = event.data
				else if (event.kind === 'outbox') lists.outbox = event.data
				else if (event.kind === 'history') lists.records = event.data
				else if (event.kind === 'questions')
					lists.asking = event.data.conflicts.map((c) => c.transfer)
				else return
				listener({ kind: 'activity', data: now() })
			}) ?? (() => {}),
	}
}
