import { cleanup, render, screen } from '@testing-library/react'
import { afterEach, expect, it } from 'vitest'
import { ShareLink, untilTime } from './ShareLink'

afterEach(cleanup)

it('says until when the link works', () => {
	const at = Date.now() + 60_000
	render(<ShareLink url="waft://receive#x" expiresAtMs={at} />)
	expect(screen.getByText(`Works until ${untilTime(at)}`)).toBeTruthy()
})

it('names today and tomorrow, and dates further out', () => {
	const now = new Date(2026, 11, 8, 15, 0).getTime()
	const time = (h: number) =>
		new Date(2026, 0, 1, h, 30).toLocaleTimeString(undefined, {
			timeStyle: 'short',
		})
	expect(untilTime(new Date(2026, 11, 8, 18, 30).getTime(), now)).toBe(
		`today, ${time(18)}`
	)
	expect(untilTime(new Date(2026, 11, 9, 15, 30).getTime(), now)).toBe(
		`tomorrow, ${time(15)}`
	)
	expect(untilTime(new Date(2026, 11, 12, 15, 30).getTime(), now)).not.toMatch(
		/today|tomorrow/
	)
})
