/** Questions Waft asks once on this device, whatever the answer. */
export const SETUP = 'waft.setupDismissed'
export const OPEN_AT_LOGIN = 'waft.openAtLoginAsked'
export const HOLD_SENDS = 'waft.holdingSuggested'

export function wasAnswered(key: string) {
	try {
		return localStorage.getItem(key) === '1'
	} catch {
		return false
	}
}

export function markAnswered(key: string) {
	try {
		localStorage.setItem(key, '1')
	} catch {
		// Asked again next launch; nothing is lost.
	}
}
