import { useMemo } from 'react'
import {
	useHistory,
	useHolding,
	useOffers,
	useOutbox,
	usePlaced,
	useTransfers,
} from '@/core'
import type { t } from '@/i18n'
import { activityOf, waitingSends } from '@/lib/activity'

/** Every transfer this device knows of, each in one place. */
export function useActivity() {
	const transfers = useTransfers()
	const outbox = useOutbox().data
	const records = useHistory().data
	const placed = usePlaced().data
	const offers = useOffers()
	return useMemo(
		() => activityOf({ placed, transfers, outbox, records, offers }),
		[placed, transfers, outbox, records, offers]
	)
}

/** Every send in the Outbox that is one of its own, not a standby copy. */
export function useWaitingSends() {
	const placed = usePlaced().data
	const outbox = useOutbox().data
	return useMemo(() => waitingSends(placed, outbox), [placed, outbox])
}

export interface ActivityCounts {
	/** On their way, waiting to go and, on desktops, held for others. */
	history: number
	attention: number
}

/** What the History tab counts. */
export function useHistoryActivity(): ActivityCounts {
	const { running, waiting, asking, offers, stuck, attention } = useActivity()
	const holding = useHolding()
	const held = holding?.available ? holding.items.length : 0
	return {
		history: running.length + waiting.length + held,
		attention: asking.length + offers.length + stuck.length + attention.length,
	}
}

/** "2 in progress, 1 needs attention"; empty when there is neither. */
export const activityText = (
	{ history = 0, attention = 0 }: Partial<ActivityCounts>,
	translate: typeof t
) =>
	[
		history && translate('nav.inProgress', { count: history }),
		attention && translate('nav.attention', { count: attention }),
	]
		.filter(Boolean)
		.join(', ')
