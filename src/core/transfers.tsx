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
	route?: Route
	link?: string
	outcome?: TransferOutcome
}

export type Transfers = Record<TransferId, TransferView>

/** A stable key for a recipient, for maps and React keys. */
export function recipientKey(recipient: Recipient): string {
	return recipient.kind === 'contact'
		? `contact:${recipient.id}`
		: recipient.kind === 'nearby'
			? `nearby:${recipient.deviceId}`
			: 'link'
}

/** Applies one transfer event. Events for a transfer that never started are dropped. */
export function applyTransferEvent(
	transfers: Transfers,
	{ id, change }: TransferEvent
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
			},
		}
	}
	const current = transfers[id]
	if (!current) return transfers
	let next: TransferView
	switch (change.kind) {
		case 'progress':
			next = { ...current, done: change.done, total: change.total }
			break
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
			next = { ...current, route: change.route }
			break
		case 'linkReady':
			next = { ...current, link: change.url }
			break
		case 'finished':
			next = { ...current, outcome: change.outcome }
			break
	}
	return { ...transfers, [id]: next }
}

const TransfersContext = createContext<Transfers>({})

/** Tracks every transfer for the app's lifetime, so progress survives route changes. */
export function TransfersProvider({ children }: { children: ReactNode }) {
	const [transfers, apply] = useReducer(applyTransferEvent, {})
	useCoreEvents((event) => {
		if (event.kind === 'transfer') apply(event.data)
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
