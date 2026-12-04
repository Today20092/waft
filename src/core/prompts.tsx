// Questions the core asks the user: an incoming send, a pair request, and
// whether a receive may replace existing files. Each waits in the core until
// the matching answer command, or closes on its own: a pair request times out
// or the other side gives up; an offer or conflict ends with its transfer
// (the sender cancelled, the offer expired).

import { useState } from 'react'
import { useClient, useCoreEvents } from './react'
import type {
	IncomingOffer,
	PairRequest,
	PairWaiting,
	ReceiveConflict,
} from './types'

/** The code to show after asking a Nearby device to pair, with its device id. */
export function usePairWaiting(): [PairWaiting | null, () => void] {
	const [waiting, setWaiting] = useState<PairWaiting | null>(null)
	useCoreEvents((event) => {
		if (event.kind === 'pairWaiting') setWaiting(event.data)
	})
	return [waiting, () => setWaiting(null)]
}

/** The oldest unanswered prompt of each kind, and a way to answer it. */
export function usePrompts() {
	const client = useClient()
	const [offers, setOffers] = useState<IncomingOffer[]>([])
	const [pairs, setPairs] = useState<PairRequest[]>([])
	const [conflicts, setConflicts] = useState<ReceiveConflict[]>([])

	useCoreEvents((event) => {
		if (event.kind === 'incomingOffer') setOffers((q) => [...q, event.data])
		else if (event.kind === 'pairRequest') setPairs((q) => [...q, event.data])
		else if (event.kind === 'pairRequestClosed') {
			const id = event.data
			setPairs((q) => q.filter((p) => p.id !== id))
		} else if (event.kind === 'receiveConflict')
			setConflicts((q) => [...q, event.data])
		else if (
			event.kind === 'transfer' &&
			event.data.change.kind === 'finished'
		) {
			const id = event.data.id
			setOffers((q) => q.filter((o) => o.id !== id))
			setConflicts((q) => q.filter((c) => c.transfer !== id))
		}
	})

	return {
		offer: offers[0],
		pair: pairs[0],
		conflict: conflicts[0],
		respondToOffer: (accept: boolean) => {
			const [first] = offers
			// By id: a double tap or a just-finished transfer must not drop the next one.
			setOffers((q) => q.filter((o) => o !== first))
			return first ? client.respondToOffer(first.id, accept) : null
		},
		respondToPair: (accept: boolean) => {
			const [first] = pairs
			setPairs((q) => q.filter((p) => p !== first))
			return first ? client.respondToPairRequest(first.id, accept) : null
		},
		resolveConflict: (replace: boolean) => {
			const [first] = conflicts
			setConflicts((q) => q.filter((c) => c !== first))
			return first ? client.resolveConflict(first.transfer, replace) : null
		},
	}
}
