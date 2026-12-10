import { type OutboxEntry, useHolding, useOutbox } from '@/core'

/** Sends waiting in the Outbox. A standby copy beside a direct offer belongs
 * to the Sending screen, so it isn't one (ADR 0013). */
export const waitingSends = (outbox: OutboxEntry[] | undefined) =>
	(outbox ?? []).filter((e) => !e.alongside)

/** The count on the History tab: sends waiting to go and, on desktops, the
 * sends this one holds for others. */
export function useHistoryActivity() {
	const waiting = waitingSends(useOutbox().data).length
	const holding = useHolding()
	return waiting + (holding?.available ? holding.items.length : 0)
}
