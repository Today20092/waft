import { createContext, type ReactNode, useContext, useReducer } from 'react'
import { useCoreEvents } from './react'
import type {
	Direction,
	ItemSummary,
	Recipient,
	RecipientState,
	Route,
	TransferEvent,
	TransferId,
	TransferOutcome,
} from './types'

/** Everything the UI knows about one transfer, folded from its events. */
export type TransferView = {
	id: TransferId
	direction: Direction
	items: ItemSummary[]
	recipients: Recipient[]
	done: number
	total: number
	/** Per recipient, keyed by {@link recipientKey}. */
	states: Record<string, RecipientState>
	/** Bytes moved per recipient; `done`/`total` above are their sums. */
	progress: Record<string, { done: number; total: number }>
	/** How bytes travel per recipient; `route` is the latest of them. */
	routes: Record<string, Route>
	route?: Route
	/** When the transfer started, from the UI's clock. */
	startedAtMs: number
	/** Recent speed in bytes per second, smoothed; 0 until bytes move. */
	bytesPerSecond: number
	/** When the last progress event arrived. */
	progressAtMs?: number
	link?: string
	/** When the link stops working (ms since the epoch). */
	linkExpiresAtMs?: number
	/** The Wormhole code a code share waits on. */
	wormholeCode?: string
	outcome?: TransferOutcome
}

export type Transfers = Record<TransferId, TransferView>

/** A stable key for a recipient, for maps and React keys. */
export function recipientKey(recipient: Recipient): string {
	return recipient.kind === 'contact'
		? `contact:${recipient.id}`
		: recipient.kind === 'nearby'
			? `nearby:${recipient.deviceId}`
			: recipient.kind
}

/** Applies one transfer event, received at `now`. Events for a transfer that never started are dropped. */
export function applyTransferEvent(
	transfers: Transfers,
	{ id, change }: TransferEvent,
	now = Date.now()
): Transfers {
	if (change.kind === 'started') {
		return {
			...transfers,
			[id]: {
				id,
				direction: change.direction,
				items: change.items,
				recipients: change.recipients,
				done: 0,
				total: change.items.reduce((sum, item) => sum + item.size, 0),
				states: {},
				progress: {},
				routes: {},
				startedAtMs: now,
				bytesPerSecond: 0,
			},
		}
	}
	const current = transfers[id]
	if (!current) return transfers
	let next: TransferView
	switch (change.kind) {
		case 'progress': {
			const progress = {
				...current.progress,
				[recipientKey(change.recipient)]: {
					done: change.done,
					total: change.total,
				},
			}
			const all = Object.values(progress)
			const done = all.reduce((sum, p) => sum + p.done, 0)
			const total = all.reduce((sum, p) => sum + p.total, 0)
			const since = (now - (current.progressAtMs ?? current.startedAtMs)) / 1000
			const rate = since > 0 ? (done - current.done) / since : 0
			next = {
				...current,
				progress,
				done,
				total,
				progressAtMs: now,
				// Smooths bursty progress events into a readable speed.
				bytesPerSecond: current.bytesPerSecond
					? current.bytesPerSecond * 0.7 + Math.max(rate, 0) * 0.3
					: Math.max(rate, 0),
			}
			break
		}
		case 'recipient':
			next = {
				...current,
				states: {
					...current.states,
					[recipientKey(change.recipient)]: change.state,
				},
			}
			break
		case 'route':
			next = {
				...current,
				route: change.route,
				routes: {
					...current.routes,
					[recipientKey(change.recipient)]: change.route,
				},
			}
			break
		case 'linkReady':
			next = {
				...current,
				link: change.url,
				linkExpiresAtMs: change.expiresAtMs,
			}
			break
		case 'wormholeCodeReady':
			next = { ...current, wormholeCode: change.code }
			break
		case 'finished':
			next = { ...current, outcome: change.outcome }
			break
	}
	const all = { ...transfers, [id]: next }
	if (change.kind !== 'finished') return all
	// An app left open for weeks would otherwise keep every transfer; History has the rest.
	const finished = Object.keys(all).filter((key) => all[key]?.outcome)
	for (const key of finished.slice(0, -KEEP_FINISHED)) delete all[key]
	return all
}

/** Finished transfers kept in memory, newest first to stay. */
export const KEEP_FINISHED = 100

const TransfersContext = createContext<Transfers>({})

/** Tracks every transfer for the app's lifetime, so progress survives route changes. */
export function TransfersProvider({ children }: { children: ReactNode }) {
	const [transfers, apply] = useReducer(
		(state: Transfers, action: { event: TransferEvent; at: number }) =>
			applyTransferEvent(state, action.event, action.at),
		{}
	)
	useCoreEvents((event) => {
		if (event.kind === 'transfer') apply({ event: event.data, at: Date.now() })
	})
	return (
		<TransfersContext.Provider value={transfers}>
			{children}
		</TransfersContext.Provider>
	)
}

export function useTransfers(): Transfers {
	return useContext(TransfersContext)
}

export function useTransfer(
	id: TransferId | undefined
): TransferView | undefined {
	const transfers = useTransfers()
	return id ? transfers[id] : undefined
}
