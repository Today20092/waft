import { useEffect } from 'react'
import { type CoreEvent, useCoreEvents, useSettings } from '@/core'
import { play, resumeOnGesture, type Sound } from '@/lib/sounds'

/** What Waft plays for an event. Haptics join this table later (#236). */
export type Cue = { sound?: Sound }

/**
 * The cue for a core event, or null for none. Once per transfer: `started`
 * and `finished` come once however many recipients a send has.
 */
export function cueFor(event: CoreEvent): Cue | null {
	// Not for a decline held for its undo window.
	if (event.kind === 'incomingOffer')
		return event.data.declined ? null : { sound: 'incoming' }
	if (event.kind !== 'transfer') return null
	const change = event.data.change
	if (change.kind === 'started')
		return change.direction === 'send' ? { sound: 'send' } : null
	if (change.kind !== 'finished') return null
	const outcome = change.outcome.kind
	return outcome === 'completed'
		? { sound: 'done' }
		: outcome === 'failed'
			? { sound: 'failed' }
			: null
}

/** Plays each event's cue while the Sounds setting is on. */
export function EventSounds() {
	const on = useSettings().data?.sounds ?? false
	useEffect(() => (on ? resumeOnGesture() : undefined), [on])
	useCoreEvents((event) => {
		const sound = on && cueFor(event)?.sound
		if (sound) play(sound)
	})
	return null
}
