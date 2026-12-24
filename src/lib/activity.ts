// Where History shows each transfer: in progress, needing attention, or
// completed. The core's live transfers, Outbox and records overlap (a queued
// send is in all three while it goes out), so this picks one place for each
// delivery. Pure: no React, no DOM.

import {
	type HistoryEntry,
	type IncomingOffer,
	type OutboxEntry,
	type ReceiveConflict,
	recipientKey,
	type Transfers,
	type TransferView,
} from '@/core'

/** Sends waiting in the Outbox. A standby copy beside a direct offer belongs
 * to the Sending screen, so it isn't one (ADR 0013). */
export const waitingSends = (outbox: OutboxEntry[] | undefined) =>
	(outbox ?? []).filter((e) => !e.alongside)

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

export function placeActivity({
	transfers,
	outbox,
	records = [],
	conflicts = [],
	offers = [],
}: {
	transfers: Transfers
	outbox?: OutboxEntry[]
	records?: HistoryEntry[]
	conflicts?: ReceiveConflict[]
	offers?: IncomingOffer[]
}): Activity {
	// A record and its transfer's last event can come in either order.
	const recorded = new Set(records.map((r) => r.id))
	const live = Object.values(transfers)
		.filter((v) => !v.outcome && !recorded.has(v.id))
		.sort((a, b) => b.startedAtMs - a.startedAtMs)
	const asks = new Set(conflicts.map((c) => c.transfer))
	// An entry going out now shows as its transfer, with its progress.
	const queue = waitingSends(outbox).filter(
		({ id, state }) =>
			!recorded.has(id) &&
			!(
				state.kind === 'delivering' &&
				(recorded.has(state.transfer) ||
					live.some((v) => v.id === state.transfer))
			)
	)
	const waits = new Set(outbox?.map((e) => e.id))
	// Rows recording how a queued recipient, or another attempt, ended: the
	// send they came from says it.
	const ends = new Set(
		records.flatMap((r) => [...r.queued.map(([, id]) => id), ...r.retries.rows])
	)
	const rows = records.flatMap((r) => {
		if (ends.has(r.id)) return []
		const away = new Set(
			[
				...r.queued.filter(([, id]) => waits.has(id)).map(([to]) => to),
				...r.retries.running,
			].map(recipientKey)
		)
		if (!away.size) return [r]
		// Whoever still waits, or is being tried again, is in progress; the row is about the rest.
		const recipients = r.recipients.filter((to) => !away.has(recipientKey(to)))
		const results = Object.fromEntries(
			Object.entries(r.results).filter(([key]) => !away.has(key))
		)
		return recipients.length ? [{ ...r, recipients, results }] : []
	})
	return {
		running: live.filter((v) => !asks.has(v.id)),
		waiting: queue.filter((e) => e.state.kind !== 'stale'),
		asking: live.filter((v) => asks.has(v.id)),
		offers: offers.filter((o) => !o.declined),
		stuck: queue.filter((e) => e.state.kind === 'stale'),
		attention: rows.filter((r) => r.needsAttention),
		completed: rows.filter((r) => !r.needsAttention),
	}
}
