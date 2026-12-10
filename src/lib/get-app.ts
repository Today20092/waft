/** Where the site lists every app; its own script marks the visitor's platform. */
export const DOWNLOAD_URL = 'https://usewaft.app/#download'

export type Os = 'windows' | 'macos' | 'linux' | 'android' | 'ios'

/**
 * The visitor's platform, read the way the site's hero reads it
 * (`site/src/components/sections/Hero.astro`), so both name the same app.
 * An iPad asking for the desktop site says Macintosh but has touch.
 */
export function detectOs(ua: string, touchPoints = 0): Os | null {
	if (/android/i.test(ua)) return 'android'
	if (
		/iphone|ipad|ipod/i.test(ua) ||
		(/macintosh/i.test(ua) && touchPoints > 1)
	)
		return 'ios'
	if (/windows/i.test(ua)) return 'windows'
	if (/macintosh|mac os x/i.test(ua)) return 'macos'
	if (/linux|cros/i.test(ua)) return 'linux'
	return null
}

export const VISITOR_OS: Os | null =
	typeof navigator === 'undefined'
		? null
		: detectOs(navigator.userAgent, navigator.maxTouchPoints)

/**
 * The same link for the installed app (`waft://receive#…`), or undefined when
 * `url` isn't a usewaft.app share, request or pairing link.
 */
export function appLink(url: string): string | undefined {
	const match = /^https:\/\/usewaft\.app\/(receive|request|pair)#(.+)$/.exec(
		url.trim()
	)
	return match ? `waft://${match[1]}#${match[2]}` : undefined
}
