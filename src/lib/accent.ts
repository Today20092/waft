import { createContext, useEffect, useState } from 'react'
import { type Accent, type Theme, useClient } from '@/core'
import { IS_TAURI } from './platform'

export const palettes = [
	'periwinkle',
	'teal',
	'green',
	'orange',
	'rose',
	'violet',
] as const satisfies readonly Accent[]

// This is only the first paint while getSettings is in flight. The core owns the
// preference. A device hue lasts only for this window, never in the settings file.
const paintKey = 'waft.appearance'
function paint(theme: Theme, palette: Accent | 'device', hue: number | null) {
	const root = document.documentElement
	if (theme === 'system') delete root.dataset.theme
	else root.dataset.theme = theme
	root.dataset.palette = palette
	if (hue !== null) root.style.setProperty('--device-hue', String(hue))
	else root.style.removeProperty('--device-hue')
}

export function restoreAppearance() {
	try {
		const [theme, name] = localStorage.getItem(paintKey)?.split(' ') ?? []
		const accent = palettes.find((p) => p === name)
		if (
			!accent ||
			(theme !== 'light' && theme !== 'dark' && theme !== 'system')
		)
			return
		paint(theme, accent, null)
		const saved = sessionStorage.getItem(paintKey)
		if (IS_TAURI && saved && Number(saved) >= 0 && Number(saved) < 360)
			paint(theme, 'device', Number(saved))
	} catch {
		// Storage can be disabled. The core will supply the appearance as usual.
	}
}

export function applyAppearance(
	theme: Theme,
	accent: Accent,
	device: boolean,
	hue: number | null
) {
	const useDevice = device && hue !== null
	paint(theme, useDevice ? 'device' : accent, hue)
	try {
		localStorage.setItem(paintKey, `${theme} ${accent}`)
		if (useDevice) sessionStorage.setItem(paintKey, String(hue))
		else sessionStorage.removeItem(paintKey)
	} catch {
		// No cache needed for subsequent changes in this window.
	}
}

/** Only the hue is used. An OS colour may be unreadable on Waft's surfaces. */
export function deviceHue(rgb: number[] | null): number | null {
	if (
		rgb?.length !== 3 ||
		rgb.some((c) => !Number.isInteger(c) || c < 0 || c > 255)
	)
		return null
	// Linear sRGB to OKLab (Björn Ottosson, https://bottosson.github.io/posts/oklab/).
	const [r, g, b] = rgb.map((byte) => {
		const c = byte / 255
		return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4
	})
	const l = Math.cbrt(0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b)
	const m = Math.cbrt(0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b)
	const s = Math.cbrt(0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b)
	const a = 1.9779984951 * l - 2.428592205 * m + 0.4505937099 * s
	const y = 0.0259040371 * l + 0.7827717662 * m - 0.808675766 * s
	// Near grey, small rounding errors can pick an arbitrary hue.
	if (Math.hypot(a, y) < 0.01) return null
	return ((Math.atan2(y, a) * 180) / Math.PI + 360) % 360
}

/** The picker and the app share one system colour reading per window. */
export const DeviceHue = createContext<number | null>(null)

export function useDeviceHue(enabled: boolean) {
	const client = useClient()
	const [hue, setHue] = useState<number | null>(() => {
		const root = document.documentElement
		return root.dataset.palette === 'device'
			? Number(root.style.getPropertyValue('--device-hue'))
			: null
	})
	useEffect(() => {
		if (!IS_TAURI || !enabled) return
		let latest = 0
		const read = () => {
			if (document.visibilityState === 'hidden') return
			const request = ++latest
			void client.deviceAccent().then(
				(rgb) => {
					if (request === latest) setHue(deviceHue(rgb))
				},
				() => {
					if (request === latest) setHue(null)
				}
			)
		}
		read()
		window.addEventListener('focus', read)
		document.addEventListener('visibilitychange', read)
		return () => {
			latest++
			window.removeEventListener('focus', read)
			document.removeEventListener('visibilitychange', read)
		}
	}, [client, enabled])
	return hue
}
