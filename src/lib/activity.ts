// What the screens read from the core's Activity: where each send and receive
// is now. The core decides the place (`crates/waft-core/src/activity.rs`);
// this only looks up the record each row names. Pure: no React, no DOM.

import {
	type HistoryEntry,
	type IncomingOffer,
	type OutboxEntry,
	type OutboxId,
	type Place,
	type Placed,
	type Recipient,
	recipientKey,
	type TransferId,
	type Transfers,
	type TransferView,
} from '@/core'

/** Sends waiting in the Outbox. A standby copy beside a direct offer belongs
 * to the Sending screen, so the core gives it no row of its own (ADR 0013). */
export function waitingSends(
	placed: Placed[] | undefined,
	outbox: OutboxEntry[] | undefined
): OutboxEntry[] {
	const sends = new Set(
		placed?.flatMap((p) => (p.outbox && p.place !== 'left' ? [p.outbox] : []))
	)
	return (outbox ?? []).filter((e) => sends.has(e.id))
}

/** One recipient of a send a screen started, by what the core gave for it. */
export interface Following {
	recipient: Recipient
	outbox?: OutboxId
	transfer?: TransferId
	/** The entry left the Outbox. */
	gone?: boolean
	/** The standby copy a holder keeps beside its offer (ADR 0013). */
	standby?: OutboxId
}

/**
 * `row` as the core places it now: in the Outbox entry that took it over, on
 * that entry's transfer while it delivers, and once the entry is gone on its
 * last try. `row` itself while the core lists nothing for it yet.
 */
export function follow<R extends Following>(row: R, placed: Placed[]): R {
	const key = recipientKey(row.recipient)
	const id = row.outbox ?? row.transfer
	const found =
		(row.outbox && placed.find((p) => p.outbox === row.outbox)) ||
		placed.find((p) => p.id === id && recipientKey(p.to) === key)
	if (!found) return row
	return {
		...row,
		transfer: found.transfer ?? undefined,
		outbox: found.outbox ?? undefined,
		gone: found.place === 'left' || undefined,
		standby: found.standby ?? undefined,
	}
}

/** Whether Outbox entry `id` was listed and has left. */
export const leftOutbox = (placed: Placed[], id: OutboxId | undefined) =>
	!!id && placed.some((p) => p.outbox === id && p.place === 'left')

export interface Activity {
	running: TransferView[]
	waiting: OutboxEntry[]
	/** Running, but stopped on keep both or replace. The prompt over every
	 * screen asks it; History only says so, and never asks again. */
	asking: TransferView[]
	/** Offers no one answered yet: the prompt asks, and one put off waits here. */
	offers: IncomingOffer[]
	/** Waited too long, or its files are gone: kept or discarded by the user. */
	stuck: OutboxEntry[]
	attention: HistoryEntry[]
	completed: HistoryEntry[]
}

/** The record each placed row names, by where History shows it. */
export function activityOf({
	placed = [],
	transfers,
	outbox = [],
	records = [],
	offers = [],
}: {
	placed?: Placed[]
	transfers: Transfers
	outbox?: OutboxEntry[]
	records?: HistoryEntry[]
	offers?: IncomingOffer[]
}): Activity {
	const at = (place: Place) => placed.filter((p) => p.place === place)
	const views = (place: Place) =>
		[...new Set(at(place).map((p) => p.transfer))]
			.flatMap((id) => transfers[id ?? ''] ?? [])
			.sort((a, b) => b.startedAtMs - a.startedAtMs)
	const entries = (place: Place) =>
		at(place).flatMap((p) => outbox.find((e) => e.id === p.outbox) ?? [])
	const byId = new Map(records.map((r) => [r.id, r]))
	const rows = (place: Place) => {
		const about = new Map<string, Set<string>>()
		for (const { history, to } of at(place)) {
			if (!history) continue
			const keys = about.get(history) ?? new Set()
			about.set(history, keys.add(recipientKey(to)))
		}
		return [...about].flatMap(([id, keys]) => {
			const r = byId.get(id)
			if (!r) return []
			// Whoever is under way has a row of their own: this one is about the rest.
			const recipients = r.recipients.filter((to) => keys.has(recipientKey(to)))
			if (recipients.length === r.recipients.length) return [r]
			const results = Object.fromEntries(
				Object.entries(r.results).filter(([key]) => keys.has(key))
			)
			return [{ ...r, recipients, results }]
		})
	}
	return {
		running: views('running'),
		waiting: entries('waiting'),
		asking: views('asking'),
		offers: offers.filter((o) => !o.declined),
		stuck: entries('stuck'),
		attention: rows('attention'),
		completed: rows('completed'),
	}
}
