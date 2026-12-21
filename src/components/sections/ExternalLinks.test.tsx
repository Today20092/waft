import { act, cleanup, render, screen } from '@testing-library/react'
import { MemoryRouter, Route, Routes, useLocation } from 'react-router-dom'
import { afterEach, describe, expect, it } from 'vitest'
import type { WaftClient } from '@/core/client'
import { CoreProvider } from '@/core/react'
import { ExternalLinks, useExternalLinkTarget } from './ExternalLinks'

function HistoryProbe() {
	useExternalLinkTarget(true)
	const { state } = useLocation()
	return <p>{`History page: ${state?.row ?? state?.prompt ?? 'no row'}`}</p>
}

function mount(launchLink: string | null) {
	const client = {
		onEvent: () => () => {},
		onExternalLink: (listener: (url: string) => void) => {
			if (launchLink) listener(launchLink)
			return () => {}
		},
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

	it('opens People, History and the selected question from notifications', async () => {
		let follow: ((url: string, rendered?: () => void) => void) | undefined
		const client = {
			onEvent: () => () => {},
			onExternalLink: (listener: (url: string) => void) => {
				follow = listener
				return () => {}
			},
		} as unknown as WaftClient
		render(
			<MemoryRouter>
				<CoreProvider client={client}>
					<ExternalLinks>
						<Routes>
							<Route path="/" element={null} />
							<Route path="/contacts" element={<div>People</div>} />
							<Route path="/history" element={<HistoryProbe />} />
						</Routes>
					</ExternalLinks>
				</CoreProvider>
			</MemoryRouter>
		)
		await act(async () => follow?.('waft://prompt#pair:b'))
		expect(screen.getByText('History page: pair:b')).toBeTruthy()
		await act(async () => follow?.('waft://people'))
		expect(screen.getByText('People')).toBeTruthy()
		await act(async () => follow?.('waft://history'))
		expect(screen.getByText('History page: no row')).toBeTruthy()
		// A finished transfer's notification names its row.
		let acknowledged = false
		await act(async () => {
			follow?.('waft://history#t1', () => {
				expect(screen.getByText('History page: t1')).toBeTruthy()
				acknowledged = true
			})
			expect(acknowledged).toBe(false)
		})
		expect(acknowledged).toBe(true)
		expect(screen.getByText('History page: t1')).toBeTruthy()
	})

	it('asks nothing without a launch link', async () => {
		mount(null)
		await act(async () => {})
		expect(screen.queryByText('Pair with this invite?')).toBeNull()
	})
})
