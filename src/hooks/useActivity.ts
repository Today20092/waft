import { type OutboxEntry, useOutbox } from '@/core'

/** Sends waiting in the Outbox. A standby copy beside a direct offer belongs
 * to the Sending screen, so it isn't one (ADR 0013). */
export const waitingSends = (outbox: OutboxEntry[] | undefined) =>
	(outbox ?? []).filter((e) => !e.alongside)

/** The count on the History tab: sends waiting to go. Holding for others
 * (#448) adds its sends here. */
export const useHistoryActivity = () => waitingSends(useOutbox().data).length
