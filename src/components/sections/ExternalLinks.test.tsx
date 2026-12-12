import { act, cleanup, render, screen } from '@testing-library/react'
import { MemoryRouter, Route, Routes, useLocation } from 'react-router-dom'
import { afterEach, describe, expect, it } from 'vitest'
import type { WaftClient } from '@/core/client'
import { CoreProvider } from '@/core/react'
import { ExternalLinks } from './ExternalLinks'

const HistoryProbe = () => (
	<p>{`History page: ${useLocation().state?.row ?? 'no row'}`}</p>
)

function mount(launchLink: string | null) {
	const client = {
		onEvent: () => () => {},
		onExternalLink: () => () => {},
		takeExternalLink: async () => launchLink,
	} as unknown as WaftClient
	render(
		<MemoryRouter>
			<CoreProvider client={client}>
				<ExternalLinks />
			</CoreProvider>
		</MemoryRouter>
	)
}

describe('a waft:// link that launched the app', () => {
	afterEach(cleanup)

	it('asks before pairing with a launch pairing link', async () => {
		mount('waft://pair#ci-cold')
		await act(async () => {})
		expect(await screen.findByText('Pair with this invite?')).toBeTruthy()
	})

	it("opens History from the tray's holding line", async () => {
		let follow: ((url: string) => void) | undefined
		const client = {
			onEvent: () => () => {},
			onExternalLink: (listener: (url: string) => void) => {
				follow = listener
				return () => {}
			},
			takeExternalLink: async () => null,
		} as unknown as WaftClient
		render(
			<MemoryRouter>
				<CoreProvider client={client}>
					<ExternalLinks />
					<Routes>
						<Route path="/" element={null} />
						<Route path="/history" element={<HistoryProbe />} />
					</Routes>
				</CoreProvider>
			</MemoryRouter>
		)
		await act(async () => follow?.('waft://history'))
		expect(screen.getByText('History page: no row')).toBeTruthy()
		// A finished transfer's notification names its row.
		await act(async () => follow?.('waft://history#t1'))
		expect(screen.getByText('History page: t1')).toBeTruthy()
	})

	it('asks nothing without a launch link', async () => {
		mount(null)
		await act(async () => {})
		expect(screen.queryByText('Pair with this invite?')).toBeNull()
	})
})
