import { Toast } from '@base-ui/react/toast'
import { useEffect, useRef, useState } from 'react'
import { type CoreEvent, useCoreEvents, useSettings } from '@/core'
import { buzz, type Haptic } from '@/lib/haptics'
import { play, resumeOnGesture, type Sound } from '@/lib/sounds'

/** What Waft plays for an event: a sound, a phone haptic, or both. */
type Cue = { sound?: Sound; haptic?: Haptic }

/**
 * The cue for a core event, or null for none. Once per transfer: `started`
 * and `finished` come once however many recipients a send has. `mySend`:
 * the transfer is one this device sent.
 */
export function cueFor(event: CoreEvent, mySend = false): Cue | null {
	// Not for a decline held for its undo window.
	if (event.kind === 'incomingOffer')
		return event.data.declined ? null : { sound: 'incoming', haptic: 'impact' }
	// Someone asks to pair while Waft is in front: a light tap, no sound.
	if (event.kind === 'pairRequest')
		return event.data.incoming ? { haptic: 'light' } : null
	if (event.kind !== 'transfer') return null
	const change = event.data.change
	if (change.kind === 'started')
		return change.direction === 'send' ? { sound: 'send' } : null
	if (change.kind !== 'finished') return null
	const outcome = change.outcome
	switch (outcome.kind) {
		case 'completed':
			return { sound: 'done', haptic: 'success' }
		case 'failed':
			// Nobody answered yet: like a no, a warning.
			if (outcome.error.kind === 'noAnswer')
				return { sound: 'failed', haptic: 'warning' }
			return { sound: 'failed', haptic: 'error' }
		case 'heldRemoved':
			return { sound: 'failed', haptic: 'error' }
		case 'declined':
			// My send was turned down: a warning, not an error. An offer I turned
			// down myself needs none.
			return mySend ? { sound: 'failed', haptic: 'warning' } : null
		case 'expired':
		case 'heldExpired':
			return { haptic: 'warning' }
		// Cancelled: the user did it.
		default:
			return null
	}
}

/**
 * `cueFor` over a stream of events: remembers which transfers this device
 * started sending, to tell a decline it got from one it gave.
 */
export function cueTracker() {
	const sends = new Set<string>()
	return (event: CoreEvent): Cue | null => {
		let mySend = false
		if (event.kind === 'transfer') {
			const { id, change } = event.data
			if (change.kind === 'started' && change.direction === 'send')
				sends.add(id)
			mySend = sends.has(id)
			if (change.kind === 'finished') sends.delete(id)
		}
		return cueFor(event, mySend)
	}
}

/** Taps that click: switches and the controls marked `data-tap` (Send, Accept, Decline, Undo). */
const TAP = '[role="switch"]:not([data-disabled]), [data-tap]'

const ERROR: Cue = { sound: 'failed', haptic: 'error' }
const PAIRED: Cue = { sound: 'done', haptic: 'success' }

/**
 * Watches events for a pairing that finishes: a device that asked to pair
 * (`pairRequest`, or `pairWaiting` while its code stays up) then turns up as
 * a new contact. Returns true once per such contact.
 */
export function pairingTracker(): (event: CoreEvent) => boolean {
	const pairing = new Set<string>()
	let known: Set<string> | undefined
	return (event) => {
		if (event.kind === 'pairRequest' || event.kind === 'pairWaiting') {
			pairing.add(event.data.deviceId)
			return false
		}
		if (event.kind !== 'contacts') return false
		const before = known
		known = new Set(event.data.map((c) => c.id))
		let done = false
		for (const id of pairing) {
			// Already a contact before: this snapshot is some other change.
			if (!known.has(id) || before?.has(id)) continue
			pairing.delete(id)
			done = true
		}
		return done
	}
}

/** Plays each event's cue, and a tap cue on a few taps, while the Sounds and Haptics settings are on. */
export function EventSounds() {
	const settings = useSettings().data
	const sounds = settings?.sounds ?? false
	const haptics = settings?.haptics ?? false
	const [paired] = useState(pairingTracker)
	const perform = (cue: Cue | null) => {
		if (sounds && cue?.sound) play(cue.sound)
		if (haptics && cue?.haptic) buzz(cue.haptic)
	}
	useEffect(() => (sounds ? resumeOnGesture() : undefined), [sounds])
	const cues = useRef(cueTracker()).current
	useEffect(() => {
		if (!sounds && !haptics) return
		// Clicks only, so never on hover; keyboard activation clicks too.
		const onClick = (event: MouseEvent) => {
			if (!(event.target instanceof Element && event.target.closest(TAP)))
				return
			if (sounds) play('tap')
			if (haptics) buzz('selection')
		}
		window.addEventListener('click', onClick, { capture: true })
		return () => window.removeEventListener('click', onClick, { capture: true })
	}, [sounds, haptics])
	useCoreEvents((event) => {
		// Tracked even while both are off, so turning one on mid-pairing still works.
		if (paired(event)) perform(PAIRED)
		else perform(cues(event))
	})
	// Error toasts all come from a command the user started; background errors
	// reach the user as notifications or inline notes instead.
	const { toasts } = Toast.useToastManager()
	const shown = useRef(new Set<string>())
	useEffect(() => {
		if (toasts.some((t) => t.type === 'error' && !shown.current.has(t.id)))
			perform(ERROR)
		shown.current = new Set(toasts.map((t) => t.id))
	})
	return null
}
