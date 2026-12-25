import { act, cleanup, fireEvent, render, screen } from '@testing-library/react'
import { MemoryRouter, Route, Routes } from 'react-router-dom'
import { afterEach, describe, expect, it } from 'vitest'
import type { WaftClient } from '@/core/client'
import { CoreProvider } from '@/core/react'
import type { Holding } from '@/core/types'
import { withActivity } from '@/lib/activity-fixture'
import { DevicesPage } from './devices'

async function openMap(holding: Holding, at = '/devices') {
	const client = {
		onEvent: () => () => {},
		getSettings: async () => ({
			holdForMyDevices: true,
			holdForContacts: false,
			holdLimitBytes: 10 * 2 ** 30,
		}),
		listContacts: async () => [],
		listOutbox: async () => [],
		// No map: this test is about what sits below it.
		myDevice: () => new Promise(() => {}),
		holding: async () => holding,
	}
	render(
		<MemoryRouter initialEntries={[at]}>
			<CoreProvider client={withActivity(client) as unknown as WaftClient}>
				<Routes>
					<Route path="/devices" element={<DevicesPage />} />
					<Route path="/settings/holding" element={<p>Holding settings</p>} />
				</Routes>
			</CoreProvider>
		</MemoryRouter>
	)
	await act(async () => {})
}

const desktop: Holding = {
	available: true,
	items: [],
	usedBytes: 0,
	maxLimitBytes: null,
	folderMissing: false,
}

describe('Devices map holding card', () => {
	afterEach(cleanup)

	it('sums up holding and opens its settings', async () => {
		await openMap(desktop)
		expect(screen.getByText('On · 0 B / 10 GB · 0 sends')).not.toBeNull()
		fireEvent.click(
			screen.getByRole('button', { name: 'Manage holding settings' })
		)
		expect(screen.getByText('Holding settings')).not.toBeNull()
	})

	it('is not there where this device never holds', async () => {
		await openMap({ ...desktop, available: false })
		expect(screen.queryByRole('heading', { name: 'Hold sends' })).toBeNull()
	})

	it('sends old links to the holding settings', async () => {
		await openMap(desktop, '/devices#holding')
		expect(screen.getByText('Holding settings')).not.toBeNull()
	})
})
