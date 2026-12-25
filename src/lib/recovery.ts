// What a screen says about one person a send went to, beside the core's
// answer for them (`HistoryEntry.next`). Pure: no React, no DOM.

import { type HistoryEntry, type Recipient, recipientKey } from '@/core'

/** Whether another attempt for them is under way. */
export const isRetrying = (rec: HistoryEntry, to: Recipient) =>
	rec.retries.running.some((r) => recipientKey(r) === recipientKey(to))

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
