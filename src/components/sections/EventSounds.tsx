import { useEffect } from 'react'
import { type CoreEvent, useCoreEvents, useSettings } from '@/core'
import { isDeclined } from '@/lib/format'
import { buzz, type Haptic } from '@/lib/haptics'
import { play, resumeOnGesture, type Sound } from '@/lib/sounds'

/** What Waft plays for an event: a sound, a phone haptic, or both. */
export type Cue = { sound?: Sound; haptic?: Haptic }

/**
 * The cue for a core event, or null for none. Once per transfer: `started`
 * and `finished` come once however many recipients a send has.
 */
export function cueFor(event: CoreEvent): Cue | null {
	// Not for a decline held for its undo window.
	if (event.kind === 'incomingOffer')
		return event.data.declined ? null : { sound: 'incoming', haptic: 'impact' }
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
			// My send was turned down: a warning, not an error.
			return {
				sound: 'failed',
				haptic: isDeclined(outcome) ? 'warning' : 'error',
			}
		case 'expired':
			return { haptic: 'warning' }
		// Cancelled, or `declined` (I turned an offer down): the user did it.
		default:
			return null
	}
}

/** Plays each event's cue while the Sounds and Haptics settings are on. */
export function EventSounds() {
	const settings = useSettings().data
	const sounds = settings?.sounds ?? false
	const haptics = settings?.haptics ?? false
	useEffect(() => (sounds ? resumeOnGesture() : undefined), [sounds])
	useCoreEvents((event) => {
		const cue = (sounds || haptics) && cueFor(event)
		if (!cue) return
		if (sounds && cue.sound) play(cue.sound)
		if (haptics && cue.haptic) buzz(cue.haptic)
	})
	return null
}
