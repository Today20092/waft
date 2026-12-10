import { cleanup, render, screen } from '@testing-library/react'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, describe, expect, it } from 'vitest'
import { AppNav, NavCounts } from './AppNav'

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

	it('counts sends waiting on the History tab, in its name too', () => {
		render(
			<NavCounts.Provider value={{ history: 3 }}>
				<AppNav active="send" variant="bar" />
			</NavCounts.Provider>,
			{ wrapper: MemoryRouter }
		)
		const history = screen.getByRole('link', { name: 'History, 3 waiting' })
		expect(history.textContent).toBe('3History')
		expect(screen.getAllByRole('link')).toHaveLength(4)
	})

	it('shows no count when nothing waits', () => {
		render(
			<NavCounts.Provider value={{ history: 0 }}>
				<AppNav active="history" />
			</NavCounts.Provider>,
			{ wrapper: MemoryRouter }
		)
		expect(screen.getByRole('link', { name: 'History' })).toBeTruthy()
	})
})
