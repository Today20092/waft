// Sends feedback and crash reports to api.usewaft.app. Every caller (the
// feedback sheet, the crash prompt) goes through sendFeedback.

export const FEEDBACK_URL = 'https://api.usewaft.app/feedback'
export const PRIVACY_URL = 'https://usewaft.app/privacy'
export const TURNSTILE_SITE_KEY = '0x4AAAAAAGfHEy8P0kWMy6xW'

export type FeedbackKind = 'bug' | 'idea' | 'other' | 'crash'

export type FeedbackReport = {
	kind: FeedbackKind
	source: 'app' | 'web' | 'site'
	message: string
	email?: string
	diagnostics?: Record<string, string>
	turnstile?: string
}

/** What the API accepts as an email address (services/api). */
export const EMAIL = /^[^\s@]+@[^\s@]+\.[^\s@]+$/

/**
 * `slowDown`: too many reports from this network; try again in a minute.
 * `badEmail`: the API rejected the email address.
 */
export type FeedbackResult = 'sent' | 'slowDown' | 'badEmail' | 'failed'

export async function sendFeedback(
	report: FeedbackReport
): Promise<FeedbackResult> {
	try {
		const response = await fetch(FEEDBACK_URL, {
			method: 'POST',
			headers: { 'content-type': 'application/json' },
			body: JSON.stringify(report),
		})
		if (response.ok) return 'sent'
		if (response.status === 429) return 'slowDown'
		if (response.status === 400) {
			const body = await response.json().catch(() => null)
			if (body?.error === 'email') return 'badEmail'
		}
		return 'failed'
	} catch {
		return 'failed'
	}
}

type UADataLike = {
	platform?: string
	getHighEntropyValues?: (
		hints: string[]
	) => Promise<{ platformVersion?: string }>
}

/**
 * The platform and its version, from the webview: `navigator.userAgentData`
 * where it exists (Chromium, so WebView2 and Android), else the user agent.
 */
export async function describeDevice(
	nav: Navigator = navigator
): Promise<string> {
	const ua = nav.userAgent
	const data = (nav as Navigator & { userAgentData?: UADataLike }).userAgentData
	const version = await data?.getHighEntropyValues?.(['platformVersion']).then(
		(v) => v.platformVersion,
		() => undefined
	)
	if (data?.platform && version) {
		// Windows 11 reports itself as platform version 13 or later.
		if (data.platform === 'Windows')
			return Number.parseInt(version, 10) >= 13 ? 'Windows 11' : 'Windows 10'
		return `${data.platform} ${version}`
	}
	// Every Mac's user agent says 10_15_7, so its version means nothing.
	if (/Macintosh/.test(ua)) return 'macOS'
	const match =
		/Android [\d.]+/.exec(ua) ??
		/(?:iPhone|CPU) OS [\d_]+/.exec(ua) ??
		/Windows NT [\d.]+/.exec(ua) ??
		/Linux/.exec(ua)
	return match ? match[0].replaceAll('_', '.') : 'Unknown'
}
