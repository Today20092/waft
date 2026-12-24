// Questions the core asks the user: an incoming send, a pair request, and
// whether a receive may replace existing files. The core keeps them until
// answered or closed, and sends them all whenever one changes.

import { useReducer, useState } from 'react'
import type { WaftClient } from './client'
import { useClient, useCoreEvents, useLive } from './react'
import type { PairWaiting } from './types'

/** The code to show after asking a Nearby device to pair, with its device id. */
export function usePairWaiting(): [PairWaiting | null, () => void] {
	const [waiting, setWaiting] = useState<PairWaiting | null>(null)
	useCoreEvents((event) => {
		if (event.kind === 'pairWaiting') setWaiting(event.data)
	})
	return [waiting, () => setWaiting(null)]
}

const loadQuestions = (c: WaftClient) => c.questions()

/** Receives stopped on keep both or replace, to show and not to answer. */
export const useConflicts = () =>
	useLive('questions', loadQuestions).data?.conflicts

/** Incoming offers still open, for History to list the ones put off. */
export const useOffers = () => useLive('questions', loadQuestions).data?.offers

/** Prefer the question the person tapped while it is open, then resume
 * the usual oldest-first order. A link can only select, never answer.
 * `visit` names the navigation that chose it, so choosing one put off asks again. */
export function usePrompts(preferred?: string, visit?: string) {
	const client = useClient()
	const questions = useLive('questions', loadQuestions).data
	// Answered here but not yet closed by the core: hidden, and never answered
	// twice, so a double tap can't reach the next one.
	const [answered] = useState(() => new Set<string>())
	// Offers put off: open in the core, listed in History, not asked over the
	// screen until chosen. Lost with the window, which then asks again.
	const [aside] = useState(() => new Set<string>())
	const [visits] = useState(() => new Set<string>())
	if (preferred && visit && !visits.has(visit)) {
		visits.add(visit)
		aside.delete(preferred)
	}
	const [, rerender] = useReducer((n: number) => n + 1, 0)
	// A failed call puts the question back, so the user can try again.
	const undoOnFail = (sent: Promise<null>, undo: () => void) =>
		sent.catch((error: unknown) => {
			undo()
			rerender()
			throw error
		})
	const asks = (key: string) => !answered.has(key) && !aside.has(key)
	const open = <T,>(list: T[] | undefined, key: (item: T) => string) =>
		list?.find((item) => key(item) === preferred && asks(key(item))) ??
		list?.find((item) => asks(key(item)))
	const answer = <T,>(
		item: T | undefined,
		key: (item: T) => string,
		send: (item: T) => Promise<null>
	) => {
		if (!item || answered.has(key(item))) return null
		answered.add(key(item))
		rerender()
		return undoOnFail(send(item), () => answered.delete(key(item)))
	}

	const offerKey = (o: { id: string }) => `offer:${o.id}`
	const pairKey = (p: { id: string }) => `pair:${p.id}`
	const conflictKey = (c: { transfer: string }) => `conflict:${c.transfer}`
	// Declined or undone here, ahead of the core's echo, so the sheet never
	// closes in between. A first decline only holds it (`declined`) until the
	// core's undo window ends; Undo or a final answer comes after.
	const [declining] = useState(() => new Map<string, boolean>())
	if (questions) {
		// Once the core says the same, its word counts again: an Undo from a
		// notification then shows here. Closed questions are forgotten.
		const keys = new Set([
			...questions.offers.map(offerKey),
			...questions.pairRequests.map(pairKey),
			...questions.conflicts.map(conflictKey),
		])
		for (const key of answered) if (!keys.has(key)) answered.delete(key)
		for (const key of aside) if (!keys.has(key)) aside.delete(key)
		for (const [id, declined] of declining) {
			const o = questions.offers.find((o) => o.id === id)
			if (!o || o.declined === declined) declining.delete(id)
		}
	}
	const offers = questions?.offers.map((o) => ({
		...o,
		declined: declining.get(o.id) ?? o.declined,
	}))
	const offer = open(offers, offerKey)
	const hold = (declined: boolean, send: (id: string) => Promise<null>) => {
		// The map, not this render's offer: a double tap holds once.
		if (!offer || (declining.get(offer.id) ?? offer.declined) === declined)
			return null
		const { id } = offer
		const before = declining.get(id)
		declining.set(id, declined)
		rerender()
		return undoOnFail(send(id), () =>
			before === undefined ? declining.delete(id) : declining.set(id, before)
		)
	}
	const showOffer = offer && offerKey(offer) === preferred
	const pair = showOffer ? undefined : open(questions?.pairRequests, pairKey)
	const showPair = pair && pairKey(pair) === preferred
	const conflict =
		showOffer || showPair ? undefined : open(questions?.conflicts, conflictKey)

	return {
		offer,
		pair,
		conflict,
		/** Other offers to be asked about after this one. */
		more:
			offers?.filter(
				(o) => o.id !== offer?.id && !o.declined && asks(offerKey(o))
			).length ?? 0,
		/** Not now: the offer stays open, and History lists it. */
		putOff: () => {
			if (!offer) return
			aside.add(offerKey(offer))
			rerender()
		},
		respondToOffer: (accept: boolean) =>
			!accept && offer && !offer.declined
				? hold(true, (id) => client.respondToOffer(id, false))
				: answer(offer, offerKey, (o) => client.respondToOffer(o.id, accept)),
		undoDecline: () => hold(false, (id) => client.undoDecline(id)),
		acceptOfferInto: (folder: string) =>
			answer(offer, offerKey, (o) => client.acceptOfferInto(o.id, folder)),
		respondToPair: (accept: boolean) =>
			answer(pair, pairKey, (p) => client.respondToPairRequest(p.id, accept)),
		resolveConflict: (replace: boolean) =>
			answer(conflict, conflictKey, (c) =>
				client.resolveConflict(c.transfer, replace)
			),
	}
}
