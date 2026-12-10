import { act, cleanup, fireEvent, render, screen } from '@testing-library/react'
import { afterEach, describe, expect, it } from 'vitest'
import type { WaftClient } from '@/core/client'
import { CoreProvider } from '@/core/react'
import { OfflineNetworkSheet } from './OfflineNetworkSheet'

describe('the offline network sheet', () => {
	afterEach(cleanup)

	it('drops the QR code when Android stops the network outside the app', async () => {
		let stopped: (() => void) | undefined
		const client = {
			onEvent: () => () => {},
			startHotspot: async () => ({
				ssid: 'DIRECT-waft',
				password: 'secret123',
				wpa3Only: false,
			}),
			onHotspotStopped: (listener: () => void) => {
				stopped = listener
				return () => {}
			},
		} as unknown as WaftClient
		render(
			<CoreProvider client={client}>
				<OfflineNetworkSheet open onClose={() => {}} />
			</CoreProvider>
		)
		await act(async () => {
			fireEvent.click(screen.getByRole('button', { name: 'Start network' }))
		})
		expect(screen.getByRole('button', { name: 'Stop network' })).toBeTruthy()

		await act(async () => stopped?.())
		expect(screen.getByRole('button', { name: 'Start network' })).toBeTruthy()
		expect(screen.queryByText('DIRECT-waft')).toBeNull()
	})
})
