import { cleanup, render, screen } from '@testing-library/react'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, describe, expect, it } from 'vitest'
import { AppNav } from './AppNav'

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
})
