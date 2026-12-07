import { useEffect, useRef, useState } from 'react'
import { type CoreEvent, useCoreEvents, usePrompts } from '@/core'
import type { Mood } from '@/lib/waftling/recipe'

/** The mood a core event shows on my face, or null for none. */
export function moodFor(event: CoreEvent): Mood | null {
	// Not for a decline held for its undo window.
	if (event.kind === 'incomingOffer')
		return event.data.declined ? null : 'excited'
	if (event.kind === 'pairRequest') return event.data.incoming ? 'happy' : null
	if (event.kind !== 'transfer' || event.data.change.kind !== 'finished')
		return null
	const outcome = event.data.change.outcome.kind
	return outcome === 'completed'
		? 'love'
		: outcome === 'failed' || outcome === 'heldRemoved'
			? 'surprised'
			: null
}

const SHOW_MS = 2600
const IDLE_MS = 120_000

/**
 * My face's mood from what Waft does: a reaction for a moment, sleepy when
 * nothing happens. A reaction that comes while a question covers the screen
 * (an offer, a pair request, a file conflict) waits until it closes, so it
 * isn't played where nobody can see it.
 */
export function useReactions(on: boolean): Mood {
	const [mood, setMood] = useState<Mood>('none')
	const shown = useRef<ReturnType<typeof setTimeout>>()
	const idle = useRef<ReturnType<typeof setTimeout>>()
	const held = useRef<Mood | null>(null)
	const { offer, pair, conflict } = usePrompts()
	const asking = !!(offer || pair || conflict)
	const latest = useRef(asking)
	latest.current = asking
	const rest = () => {
		clearTimeout(idle.current)
		idle.current = setTimeout(() => setMood('sleepy'), IDLE_MS)
	}
	const show = (m: Mood) => {
		clearTimeout(shown.current)
		setMood(m)
		shown.current = setTimeout(() => setMood('none'), SHOW_MS)
	}
	useCoreEvents((event) => {
		if (!on) return
		rest()
		const m = moodFor(event)
		if (!m) return setMood((now) => (now === 'sleepy' ? 'none' : now))
		// An offer or a pair request always opens its question, which may not
		// have rendered yet; anything else waits only while one is open.
		if (m === 'excited' || m === 'happy' || latest.current) held.current = m
		else show(m)
	})
	// biome-ignore lint/correctness/useExhaustiveDependencies: show only touches refs and state
	useEffect(() => {
		if (asking || !held.current) return
		show(held.current)
		held.current = null
	}, [asking])
	// biome-ignore lint/correctness/useExhaustiveDependencies: rest only touches refs
	useEffect(() => {
		if (on) rest()
		else {
			held.current = null
			setMood('none')
		}
		return () => {
			clearTimeout(shown.current)
			clearTimeout(idle.current)
		}
	}, [on])
	return mood
}
