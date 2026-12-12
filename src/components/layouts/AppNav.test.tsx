import { cleanup, render, screen } from '@testing-library/react'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, describe, expect, it } from 'vitest'
import { AppNav, NavCounts } from './AppNav'
import { ScreenShell } from './ScreenShell'

afterEach(cleanup)

const links = () => screen.getAllByRole('link').map((a) => a.textContent)

// ADR 0014: four fixed tabs; Settings lives in the sidebar or the header's gear.
describe('AppNav', () => {
	it('shows four tabs in the phone bar, without Settings', () => {
		render(<AppNav active="send" variant="bar" />, { wrapper: MemoryRouter })
		expect(links()).toEqual(['Send', 'Receive', 'People', 'History'])
	})

	it('keeps Settings in the sidebar', () => {
		render(<AppNav active="send" />, { wrapper: MemoryRouter })
		expect(links()).toEqual([
			'Send',
			'Receive',
			'People',
			'History',
			'Settings',
		])
	})

	it('counts transfers on the History tab, in its name too', () => {
		render(
			<NavCounts.Provider value={{ history: 3, attention: 1 }}>
				<AppNav active="send" variant="bar" />
			</NavCounts.Provider>,
			{ wrapper: MemoryRouter }
		)
		const history = screen.getByRole('link', {
			name: 'History, 3 in progress, 1 needs attention',
		})
		expect(history.textContent).toBe('4History')
		expect(screen.getAllByRole('link')).toHaveLength(4)
	})

	it('shows no count when nothing is under way', () => {
		render(
			<NavCounts.Provider value={{ history: 0 }}>
				<AppNav active="history" />
			</NavCounts.Provider>,
			{ wrapper: MemoryRouter }
		)
		expect(screen.getByRole('link', { name: 'History' })).toBeTruthy()
	})

	it('keeps the way to History on screens without the tab bar', () => {
		const shell = (counts: object) => (
			<NavCounts.Provider value={counts}>
				<ScreenShell title="Me" back nav="contacts">
					{null}
				</ScreenShell>
			</NavCounts.Provider>
		)
		const { rerender } = render(shell({ history: 2 }), {
			wrapper: MemoryRouter,
		})
		// The sidebar's, and the header's for narrow screens.
		const found = screen.getAllByRole('link', {
			name: 'History, 2 in progress',
		})
		expect(found.map((a) => a.getAttribute('href'))).toEqual([
			'/history',
			'/history',
		])
		rerender(shell({}))
		expect(screen.getAllByRole('link', { name: /History/ })).toHaveLength(1)
	})
})
