import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { applyAppearance, deviceHue, restoreAppearance } from './accent'

vi.mock('./platform', async (original) => ({
	...(await original<typeof import('./platform')>()),
	IS_TAURI: true,
}))

describe('device colour', () => {
	it('takes the OKLCH hue of the sRGB accent independently of brightness', () => {
		expect(deviceHue([255, 0, 0])).toBeCloseTo(29.23, 2)
		expect(deviceHue([0, 255, 0])).toBeCloseTo(142.5, 2)
		expect(deviceHue([0, 0, 255])).toBeCloseTo(264.05, 2)
		expect(deviceHue([0, 0, 40])).toBeCloseTo(264.05, 2)
	})

	it('keeps the saved palette for absent, neutral or invalid readings', () => {
		for (const rgb of [
			null,
			[0, 0, 0],
			[128, 127, 128],
			[255, 255, 255],
			[1, 2],
			[-1, 23, 45],
			[0, 0, 256],
			[NaN, 0, 0],
		]) {
			expect(deviceHue(rgb)).toBeNull()
		}
	})
})

describe('first paint', () => {
	const root = document.documentElement
	beforeEach(() => {
		for (const storage of ['localStorage', 'sessionStorage']) {
			const values = new Map<string, string>()
			vi.stubGlobal(storage, {
				getItem: (key: string) => values.get(key) ?? null,
				setItem: (key: string, value: string) => values.set(key, value),
				removeItem: (key: string) => values.delete(key),
			})
		}
	})
	function clearPaint() {
		delete root.dataset.theme
		delete root.dataset.palette
		root.style.removeProperty('--device-hue')
	}
	afterEach(() => {
		clearPaint()
		vi.unstubAllGlobals()
	})

	it('uses the device hue on reload but only keeps the preset after the window closes', () => {
		applyAppearance('dark', 'teal', true, 42)
		clearPaint()
		restoreAppearance()
		expect(root.dataset.theme).toBe('dark')
		expect(root.dataset.palette).toBe('device')
		expect(root.style.getPropertyValue('--device-hue')).toBe('42')
		sessionStorage.removeItem('waft.appearance')
		clearPaint()
		restoreAppearance()
		expect(root.dataset.palette).toBe('teal')
		expect(root.style.getPropertyValue('--device-hue')).toBe('')
	})

	it('ignores invalid data and still applies live settings with storage blocked', () => {
		localStorage.setItem('waft.appearance', 'dark unknown')
		restoreAppearance()
		expect(root.dataset.palette).toBeUndefined()
		vi.stubGlobal('localStorage', undefined)
		applyAppearance('light', 'violet', false, null)
		expect(root.dataset.theme).toBe('light')
		expect(root.dataset.palette).toBe('violet')
	})
})
