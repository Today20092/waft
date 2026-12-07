// Phone haptics through @tauri-apps/plugin-haptics (docs/research/ui-sounds.md §4).
// Only the Android and iOS apps compile the plugin in, so nothing else loads it.
import { IS_MOBILE, IS_TAURI } from '@/lib/platform'

export type Haptic =
	| 'success'
	| 'warning'
	| 'error'
	| 'impact'
	| 'light'
	| 'selection'

/** One send to five recipients can finish five times: buzz once. */
const REPEAT_MS = 100
const lastPlayed = new Map<Haptic, number>()
let plugin: Promise<typeof import('@tauri-apps/plugin-haptics')> | undefined

/** Plays `haptic` in the phone apps, unless Waft is hidden (the OS notification buzzed) or it just played. */
export function buzz(haptic: Haptic): void {
	if (!IS_TAURI || !IS_MOBILE || document.hidden) return
	const now = performance.now()
	if (now - (lastPlayed.get(haptic) ?? Number.NEGATIVE_INFINITY) < REPEAT_MS)
		return
	lastPlayed.set(haptic, now)
	plugin ??= import('@tauri-apps/plugin-haptics')
	plugin
		.then((h) =>
			haptic === 'impact' || haptic === 'light'
				? h.impactFeedback(haptic === 'light' ? 'light' : 'medium')
				: haptic === 'selection'
					? h.selectionFeedback()
					: h.notificationFeedback(haptic)
		)
		// A phone without a vibrator just stays still.
		.catch(() => {})
}
