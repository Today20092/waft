// What can be done next for each person a send went to: one rule for Send and
// History. Who Retry failed goes to is the core's answer (`retries.to`), the
// same one a notification uses (#593). Pure: no React, no DOM.

import {
	type HistoryEntry,
	type Recipient,
	type RecipientResult,
	recipientKey,
} from '@/core'

/**
 * - `retry`: it failed for them; what failed goes again, nothing twice
 * - `check`: they may have it, so ask their device first (#589)
 * - `again`: only a fresh send of everything is left, on purpose
 */
export type Recovery = 'retry' | 'check' | 'again'

const has = (list: Recipient[], to: Recipient) =>
	list.some((r) => recipientKey(r) === recipientKey(to))

/** The row that counts for `id`: its further attempts are folded into it. */
export const originOf = (
	records: HistoryEntry[] | undefined,
	id: string | null | undefined
) => {
	if (!id || !records) return undefined
	const parent = (attempt: string) =>
		records.find((r) => r.retries.rows.includes(attempt))
	const original = parent(id)
	if (original) return original
	const queued = records.find(
		(r) => r.id !== id && r.queued.some(([, q]) => q === id)
	)
	return queued
		? (parent(queued.id) ?? queued)
		: records.find((r) => r.id === id)
}

/** All or some of it was sent, but their last word was lost. */
export const mayHaveArrived = (result: RecipientResult | undefined) =>
	result?.delivery === 'unconfirmed' ||
	(result?.delivery === 'partial' && !!result.items?.unconfirmed)

/** Whether another attempt for them is under way. */
export const isRetrying = (rec: HistoryEntry, to: Recipient) =>
	has(rec.retries.running, to)

export function recoveryOf(
	rec: HistoryEntry,
	to: Recipient
): Recovery | undefined {
	if (rec.direction !== 'send' || isRetrying(rec, to)) return undefined
	if (has(rec.retries.to, to)) return 'retry'
	if (mayHaveArrived(rec.results[recipientKey(to)])) return 'check'
	return rec.sources.length && has(rec.missed, to) ? 'again' : undefined
}

/** A fresh send can save files twice that they have from this one. LocalSend
 * apps never say which those are. */
export const mayCopy = (rec: HistoryEntry, to: Recipient) => {
	const delivery = rec.results[recipientKey(to)]?.delivery
	return (
		delivery === 'partial' ||
		(delivery === 'failed' &&
			to.kind === 'nearby' &&
			to.deviceId.startsWith('localsend:'))
	)
}
