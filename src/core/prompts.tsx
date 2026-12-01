// Questions the core asks the user: an incoming send, a pair request, and
// whether a receive may replace existing files. The events and answer commands
// below are the shapes proposed to the core; they're not in `bindings.ts` yet,
// so the sheets stay closed until the core emits them, and answers report
// "not available yet" until the commands exist.
// TODO(waft): switch to the generated types once the core emits these events.

import { useState } from 'react'
import { type WaftClient, WaftError } from './client'
import { useClient, useCoreEvents } from './react'
import type { ContactId, CoreError, ItemSummary, TransferId } from './types'

/** A paired contact wants to send; Transfer waits for an answer. */
export type IncomingOffer = {
	id: string
	from: ContactId
	items: ItemSummary[]
}

/** Someone asks to pair with this device (Nearby, code or invite link). */
export type PairRequest = {
	id: string
	name: string
	/** The code both screens show; null when they redeemed an invite link. */
	code: string | null
	viaLink: boolean
}

/** A receive would write over files that already exist. */
export type ReceiveConflict = {
	transfer: TransferId
	names: string[]
}

/**
 * Nearby can't run here (no Wi-Fi, multicast blocked, permission denied);
 * `reason` is the engine's words, shown under Details. `null` once it runs again.
 */
export type NearbyUnavailable = { reason: string } | null

export type PromptEvent =
	| { kind: 'nearbyUnavailable'; data: NearbyUnavailable }
	| { kind: 'incomingOffer'; data: IncomingOffer }
	| { kind: 'pairRequest'; data: PairRequest }
	| { kind: 'receiveConflict'; data: ReceiveConflict }

/** The answer commands proposed to the core. */
type PromptCommands = {
	respondToOffer(id: string, accept: boolean): Promise<null>
	respondToPairRequest(id: string, accept: boolean): Promise<null>
	resolveConflict(transfer: TransferId, replace: boolean): Promise<null>
}

/** Calls a proposed command, or fails as "unimplemented" until the core has it. */
export function answer<K extends keyof PromptCommands>(
	client: WaftClient,
	command: K,
	...args: Parameters<PromptCommands[K]>
): Promise<null> {
	const fn = (client as unknown as Partial<PromptCommands>)[command] as
		| ((...a: unknown[]) => Promise<null>)
		| undefined
	if (!fn) {
		const error: CoreError = { kind: 'unimplemented', feature: command }
		return Promise.reject(new WaftError(error))
	}
	return fn(...args)
}

/** Why Nearby can't run, from the proposed `nearbyUnavailable` event. */
export function useNearbyUnavailable(): NearbyUnavailable {
	const [status, setStatus] = useState<NearbyUnavailable>(null)
	useCoreEvents((event) => {
		const e = event as unknown as PromptEvent
		if (e.kind === 'nearbyUnavailable') setStatus(e.data)
	})
	return status
}

/** The oldest unanswered prompt of each kind, and a way to answer it. */
export function usePrompts() {
	const client = useClient()
	const [offers, setOffers] = useState<IncomingOffer[]>([])
	const [pairs, setPairs] = useState<PairRequest[]>([])
	const [conflicts, setConflicts] = useState<ReceiveConflict[]>([])

	useCoreEvents((event) => {
		const e = event as unknown as PromptEvent
		if (e.kind === 'incomingOffer') setOffers((q) => [...q, e.data])
		else if (e.kind === 'pairRequest') setPairs((q) => [...q, e.data])
		else if (e.kind === 'receiveConflict') setConflicts((q) => [...q, e.data])
	})

	return {
		offer: offers[0],
		pair: pairs[0],
		conflict: conflicts[0],
		respondToOffer: (accept: boolean) => {
			const [first] = offers
			setOffers((q) => q.slice(1))
			return first ? answer(client, 'respondToOffer', first.id, accept) : null
		},
		respondToPair: (accept: boolean) => {
			const [first] = pairs
			setPairs((q) => q.slice(1))
			return first
				? answer(client, 'respondToPairRequest', first.id, accept)
				: null
		},
		resolveConflict: (replace: boolean) => {
			const [first] = conflicts
			setConflicts((q) => q.slice(1))
			return first
				? answer(client, 'resolveConflict', first.transfer, replace)
				: null
		},
	}
}
