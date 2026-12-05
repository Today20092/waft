import { act, cleanup, render, screen } from '@testing-library/react'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, describe, expect, it } from 'vitest'
import type { WaftClient } from '@/core/client'
import { CoreProvider } from '@/core/react'
import { ExternalLinks } from './ExternalLinks'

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
		expect(
			await screen.findByText('Pair with this invite?', {}, { timeout: 3000 })
		).toBeTruthy()
	})

	it('asks nothing without a launch link', async () => {
		mount(null)
		await act(async () => {})
		expect(screen.queryByText('Pair with this invite?')).toBeNull()
	})
})
