import {
	createContext,
	type ReactNode,
	useContext,
	useEffect,
	useReducer,
} from 'react'
import { useClient } from './react'
import type {
	Recipient,
	TransferEvent,
	TransferId,
	TransferStatus,
} from './types'

/** A transfer as the core reports it, plus what the UI measures itself. */
export type TransferView = TransferStatus & {
	/** When the UI first saw the transfer, from its clock. */
	startedAtMs: number
	/** When the UI saw it end. */
	endedAtMs?: number
	/** Speed over the last `RATE_WINDOW_MS`; 0 until there is enough to go by. */
	bytesPerSecond: number
	/** The recent progress events the speed comes from, oldest first. */
	samples: Sample[]
}

interface Sample {
	at: number
	done: number
	total: number
}

export type Transfers = Record<TransferId, TransferView>

/** A stable key for a recipient, for maps and React keys. The core keys
 * `states`, `progress` and `routes` the same way. */
export function recipientKey(recipient: Recipient): string {
	return recipient.kind === 'contact'
		? `contact:${recipient.id}`
		: recipient.kind === 'nearby'
			? `nearby:${recipient.deviceId}`
			: recipient.kind
}

/** Takes the core's snapshot, received at `now`, keeping the UI's own measures. */
export function applySnapshot(
	transfers: Transfers,
	snapshot: TransferStatus[],
	now = Date.now()
): Transfers {
	return Object.fromEntries(
		snapshot.map((status) => {
			const seen = transfers[status.id]
			return [
				status.id,
				{
					...status,
					startedAtMs: seen?.startedAtMs ?? now,
					endedAtMs: status.outcome ? (seen?.endedAtMs ?? now) : undefined,
					bytesPerSecond: seen?.bytesPerSecond ?? 0,
					samples: seen?.samples ?? [],
				},
			]
		})
	)
}

/** No new bytes for this long and a running transfer's speed is stale. */
export const STALL_MS = 3000
/** The speed is the average over this long, so it doesn't jump about. */
const RATE_WINDOW_MS = 5000
/** Less than this between the first and last sample says too little. */
const RATE_AFTER_MS = 1000

/** The samples the speed may use after `next`. They start over when bytes
 * moved without being seen to: after a stall, a resume or a new recipient. */
function sampled(samples: Sample[], next: Sample): Sample[] {
	const last = samples.at(-1)
	if (
		!last ||
		next.at - last.at >= STALL_MS ||
		next.done < last.done ||
		next.total !== last.total
	)
		return [next]
	return [...samples.filter((s) => next.at - s.at <= RATE_WINDOW_MS), next]
}

function rateOf(samples: Sample[]): number {
	const first = samples[0]
	const last = samples.at(-1)
	if (!first || !last || last.at - first.at < RATE_AFTER_MS) return 0
	return ((last.done - first.done) * 1000) / (last.at - first.at)
}

/** Applies a progress event, received at `now`, and measures speed. Progress
 * stays a delta because it is too frequent for whole snapshots. */
export function applyProgress(
	transfers: Transfers,
	{ id, change }: TransferEvent,
	now = Date.now()
): Transfers {
	const current = transfers[id]
	if (change.kind !== 'progress' || !current) return transfers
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
	const samples = sampled(current.samples, { at: now, done, total })
	return {
		...transfers,
		[id]: {
			...current,
			progress,
			done,
			total,
			samples,
			bytesPerSecond: rateOf(samples),
		},
	}
}

/** Clears the speed of running transfers that have had no progress for
 * `STALL_MS`, so a stall shows waiting, not its last speed and ETA. Returns
 * `transfers` itself when nothing changed, so nothing re-renders. */
export function clearStalled(
	transfers: Transfers,
	now = Date.now()
): Transfers {
	let next = transfers
	for (const view of Object.values(transfers)) {
		const last = view.samples.at(-1)?.at ?? view.startedAtMs
		if (view.outcome || !view.bytesPerSecond || now - last < STALL_MS) continue
		if (next === transfers) next = { ...transfers }
		next[view.id] = { ...view, bytesPerSecond: 0 }
	}
	return next
}

type Action =
	| { snapshot: TransferStatus[]; at: number }
	| { progress: TransferEvent; at: number }
	| { tick: true; at: number }

const TransfersContext = createContext<Transfers>({})

/** Keeps the core's transfers for the app's lifetime, so progress survives
 * route changes, and asks for them again after a reload. */
export function TransfersProvider({ children }: { children: ReactNode }) {
	const client = useClient()
	const [transfers, dispatch] = useReducer(
		(state: Transfers, action: Action) =>
			'snapshot' in action
				? applySnapshot(state, action.snapshot, action.at)
				: 'progress' in action
					? applyProgress(state, action.progress, action.at)
					: clearStalled(state, action.at),
		{}
	)
	// Progress events stop when bytes do, so a clock notices the stall.
	const moving = Object.values(transfers).some(
		(v) => !v.outcome && v.bytesPerSecond > 0
	)
	useEffect(() => {
		if (!moving) return
		const timer = setInterval(
			() => dispatch({ tick: true, at: Date.now() }),
			1000
		)
		return () => clearInterval(timer)
	}, [moving])
	useEffect(() => {
		// The getter's answer counts only until the first snapshot event, which is newer.
		let fresh = true
		const stop = client.onEvent((event) => {
			if (event.kind === 'transfers') {
				fresh = false
				dispatch({ snapshot: event.data, at: Date.now() })
			} else if (event.kind === 'transfer')
				dispatch({ progress: event.data, at: Date.now() })
		})
		client.listTransfers().then(
			(snapshot) => fresh && dispatch({ snapshot, at: Date.now() }),
			() => {}
		)
		return () => {
			fresh = false
			stop()
		}
	}, [client])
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
