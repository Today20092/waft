import { describe, expect, it } from 'vitest'
import { ACCENTS, applyAccent, contrast } from './accent'

// The tokens in index.css each accent sits on and carries.
const LIGHT_BG = '#f7f8ff'
const DARK_BG = '#12142a'

describe('accent colours', () => {
	for (const [name, { light, dark }] of Object.entries(ACCENTS)) {
		it(`${name} reads well in light and dark`, () => {
			// Button text: AA for normal text.
			expect(contrast(light, '#ffffff')).toBeGreaterThanOrEqual(4.5)
			expect(contrast(dark, DARK_BG)).toBeGreaterThanOrEqual(4.5)
			// Rings, toggles and progress against the page: AA for UI parts.
			expect(contrast(light, LIGHT_BG)).toBeGreaterThanOrEqual(3)
			expect(contrast(dark, DARK_BG)).toBeGreaterThanOrEqual(3)
		})
	}

	it('sets the tokens, and periwinkle clears them back to the brand default', () => {
		const root = document.createElement('div')
		applyAccent('teal', root)
		expect(root.style.getPropertyValue('--user-accent')).toBe('#0f766e')
		applyAccent('periwinkle', root)
		expect(root.style.getPropertyValue('--user-accent')).toBe('')
	})
})
