import {
	act,
	cleanup,
	fireEvent,
	render,
	screen,
	waitFor,
} from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import type { WaftClient } from '@/core/client'
import { CoreProvider } from '@/core/react'
import { OfflineNetworkSheet } from './OfflineNetworkSheet'

describe('the offline network sheet', () => {
	afterEach(cleanup)

	it('lets me stop the same network when I return after sending', async () => {
		const stopHotspot = vi.fn(async () => null)
		const client = {
			onEvent: () => () => {},
			onHotspotStopped: () => () => {},
			currentHotspot: async () => ({
				ssid: 'DIRECT-still-running',
				password: 'secret123',
				wpa3Only: false,
			}),
			stopHotspot,
		} as unknown as WaftClient

		render(
			<CoreProvider client={client}>
				<OfflineNetworkSheet open onClose={() => {}} />
			</CoreProvider>
		)
		expect(await screen.findByText('DIRECT-still-running')).toBeTruthy()
		fireEvent.click(screen.getByRole('button', { name: 'Stop network' }))
		expect(stopHotspot).toHaveBeenCalledOnce()
		expect(
			await screen.findByRole('button', { name: 'Start network' })
		).toBeTruthy()
	})

	it('drops the QR code when Android stops the network outside the app', async () => {
		let stopped: (() => void) | undefined
		const client = {
			onEvent: () => () => {},
			currentHotspot: async () => null,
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
		const start = await screen.findByRole('button', { name: 'Start network' })
		await waitFor(() => expect(start.hasAttribute('disabled')).toBe(false))
		await act(async () => {
			fireEvent.click(start)
		})
		expect(screen.getByRole('button', { name: 'Stop network' })).toBeTruthy()

		await act(async () => stopped?.())
		expect(screen.getByRole('button', { name: 'Start network' })).toBeTruthy()
		expect(screen.queryByText('DIRECT-waft')).toBeNull()
	})
})
