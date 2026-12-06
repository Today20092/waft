import { useEffect, useRef, useState } from 'react'
import { type CoreEvent, useCoreEvents } from '@/core'
import type { Mood } from '@/lib/waftling/recipe'

/** The mood a core event shows on my face, or null for none. */
export function moodFor(event: CoreEvent): Mood | null {
	if (event.kind === 'incomingOffer') return 'excited'
	if (event.kind === 'pairRequest') return 'happy'
	if (event.kind !== 'transfer' || event.data.change.kind !== 'finished')
		return null
	const outcome = event.data.change.outcome.kind
	return outcome === 'completed'
		? 'love'
		: outcome === 'failed'
			? 'surprised'
			: null
}

const SHOW_MS = 2600
const IDLE_MS = 120_000

/** My face's mood from what Waft does: a reaction for a moment, sleepy when nothing happens. */
export function useReactions(on: boolean): Mood {
	const [mood, setMood] = useState<Mood>('none')
	const shown = useRef<ReturnType<typeof setTimeout>>()
	const idle = useRef<ReturnType<typeof setTimeout>>()
	const rest = () => {
		clearTimeout(idle.current)
		idle.current = setTimeout(() => setMood('sleepy'), IDLE_MS)
	}
	useCoreEvents((event) => {
		if (!on) return
		rest()
		const m = moodFor(event)
		if (!m) return setMood((now) => (now === 'sleepy' ? 'none' : now))
		clearTimeout(shown.current)
		setMood(m)
		shown.current = setTimeout(() => setMood('none'), SHOW_MS)
	})
	// biome-ignore lint/correctness/useExhaustiveDependencies: rest only touches refs
	useEffect(() => {
		if (on) rest()
		else setMood('none')
		return () => {
			clearTimeout(shown.current)
			clearTimeout(idle.current)
		}
	}, [on])
	return mood
}
