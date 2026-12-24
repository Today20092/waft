import { useMemo } from 'react'
import {
	useConflicts,
	useHistory,
	useHolding,
	useOffers,
	useOutbox,
	useTransfers,
} from '@/core'
import type { t } from '@/i18n'
import { placeActivity } from '@/lib/activity'

/** Every transfer this device knows of, each in one place. */
export function useActivity() {
	const transfers = useTransfers()
	const outbox = useOutbox().data
	const records = useHistory().data
	const conflicts = useConflicts()
	const offers = useOffers()
	return useMemo(
		() => placeActivity({ transfers, outbox, records, conflicts, offers }),
		[transfers, outbox, records, conflicts, offers]
	)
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
