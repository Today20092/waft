import type { Accent } from '@/core'

/**
 * The accent colours, light and dark. `light` carries white text and `dark`
 * carries the dark background colour as text; accent.test.ts checks both pass
 * WCAG AA. Periwinkle is the brand default in index.css.
 */
export const ACCENTS: Record<Accent, { light: string; dark: string }> = {
	periwinkle: { light: '#5562e8', dark: '#8b95ff' },
	teal: { light: '#0f766e', dark: '#2dd4bf' },
	green: { light: '#15803d', dark: '#4ade80' },
	orange: { light: '#c2410c', dark: '#fb923c' },
	rose: { light: '#e11d48', dark: '#fb7185' },
	violet: { light: '#7c3aed', dark: '#a78bfa' },
}

/** Relative luminance (WCAG) of a #rrggbb colour. */
export function luminance(hex: string): number {
	const [r, g, b] = [1, 3, 5].map((i) => {
		const c = Number.parseInt(hex.slice(i, i + 2), 16) / 255
		return c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4
	})
	return 0.2126 * r + 0.7152 * g + 0.0722 * b
}

/** WCAG contrast ratio between two #rrggbb colours. */
export function contrast(a: string, b: string): number {
	const [hi, lo] = [luminance(a), luminance(b)].sort((x, y) => y - x)
	return (hi + 0.05) / (lo + 0.05)
}

/** Sets the accent the CSS tokens read (`--user-accent`, `--user-accent-dark`). */
export function applyAccent(
	accent: Accent | undefined,
	root = document.documentElement
) {
	const colours =
		accent && accent !== 'periwinkle' ? ACCENTS[accent] : undefined
	if (colours) {
		root.style.setProperty('--user-accent', colours.light)
		root.style.setProperty('--user-accent-dark', colours.dark)
	} else {
		root.style.removeProperty('--user-accent')
		root.style.removeProperty('--user-accent-dark')
	}
}
