import { cleanup, fireEvent, render, screen } from '@testing-library/react'
import { MemoryRouter, Route, Routes } from 'react-router-dom'
import { afterEach, expect, it } from 'vitest'
import { ScreenShell } from './ScreenShell'

afterEach(cleanup)

const open = (...entries: string[]) => {
	render(
		<MemoryRouter initialEntries={entries}>
			<Routes>
				<Route
					path="/me"
					element={
						<ScreenShell title="Me" back nav="contacts">
							{null}
						</ScreenShell>
					}
				/>
				<Route path="/contacts" element={<p>People list</p>} />
				<Route path="/history" element={<p>History list</p>} />
			</Routes>
		</MemoryRouter>
	)
	fireEvent.click(screen.getByRole('button', { name: 'Back' }))
}

it('goes back to the screen before', () => {
	open('/history', '/me')
	expect(screen.getByText('History list')).toBeTruthy()
})

it('goes to its tab when a bookmark opened it first', () => {
	open('/me')
	expect(screen.getByText('People list')).toBeTruthy()
})
