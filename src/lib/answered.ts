import type { Settings, WaftClient } from '@/core'

/** Questions Waft asks once on this device, and where older versions kept the answer. */
const OLD_KEYS = {
	askedSetup: 'waft.setupDismissed',
	askedOpenAtLogin: 'waft.openAtLoginAsked',
	askedToHold: 'waft.holdingSuggested',
} as const
type Question = keyof typeof OLD_KEYS

export function wasAnswered(question: Question, settings?: Settings) {
	if (settings?.[question]) return true
	try {
		return localStorage.getItem(OLD_KEYS[question]) === '1'
	} catch {
		return false
	}
}

export function markAnswered(client: WaftClient, ...questions: Question[]) {
	client
		.patchSettings(Object.fromEntries(questions.map((q) => [q, true])))
		// Asked again next launch; nothing is lost.
		.catch(() => {})
}
