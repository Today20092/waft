import { isTauri } from '@tauri-apps/api/core'

const ua = typeof navigator === 'undefined' ? '' : navigator.userAgent

/** Running inside the Tauri shell (desktop or Android), not a plain browser tab. */
export const IS_TAURI = isTauri()
export const IS_WEB = !IS_TAURI
export const IS_ANDROID = /Android/i.test(ua)
/** iPadOS Safari asks for desktop sites as a Mac; only its touch screen tells. */
export const isIos = (agent: string, touchPoints: number) =>
	/iPhone|iPad|iPod/i.test(agent) ||
	(/Macintosh/i.test(agent) && touchPoints > 1)
export const IS_IOS = isIos(
	ua,
	typeof navigator === 'undefined' ? 0 : navigator.maxTouchPoints
)
export const IS_MOBILE = IS_ANDROID || IS_IOS
export const IS_MAC = !IS_IOS && /Macintosh/i.test(ua)
export const IS_WINDOWS = /Windows/i.test(ua)
/** Browsers can't see the local network, so Nearby needs the app. */
export const IS_NEARBY_CAPABLE = IS_TAURI

/** Opens `url` in the system browser from the app (screens never import Tauri). */
export async function openInBrowser(url: string) {
	const { openUrl } = await import('@tauri-apps/plugin-opener')
	return openUrl(url)
}
