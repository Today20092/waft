import { useSyncExternalStore } from 'react'
import { keptUntil, onKeptDownloads } from '@/lib/browser-save'

/** The time until transfer `id`'s browser download can be saved again, or undefined. */
export function useKeptDownload(id: string | undefined): string | undefined {
	const until = useSyncExternalStore(onKeptDownloads, () =>
		id ? keptUntil(id) : undefined
	)
	return (
		(until &&
			new Date(until).toLocaleTimeString(undefined, { timeStyle: 'short' })) ||
		undefined
	)
}
