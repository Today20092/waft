import { act, cleanup, fireEvent, render, screen } from '@testing-library/react'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { SenderProvider } from '@/components/sender/SenderProvider'
import type { WaftClient } from '@/core/client'
import { CoreProvider } from '@/core/react'
import { TransfersProvider } from '@/core/transfers'
import type { CoreEvent, TransferStatus } from '@/core/types'
import { withActivity } from '@/lib/activity-fixture'
import { SendPage } from './send'

// A browser tab opening someone's request link (#481).
vi.mock('@/lib/platform', async (original) => ({
	...(await original<typeof import('@/lib/platform')>()),
	IS_TAURI: false,
	IS_WEB: true,
}))
vi.mock('@/components/sections/OpenAtLoginCard', () => ({
	OpenAtLoginCard: () => null,
}))
vi.mock('@/hooks/useFileDrop', () => ({ useFileDrop: () => false }))

// The name part is base64url "Sam".
const REQUEST = 'https://usewaft.app/request#a.b.U2Ft'
const settle = () => act(async () => {})

async function openRequest() {
	const listeners = new Set<(event: CoreEvent) => void>()
	const client = {
		onEvent: (listener: (event: CoreEvent) => void) => {
			listeners.add(listener)
			return () => listeners.delete(listener)
		},
		onExternalItems: () => () => {},
		listTransfers: async () => [],
		takeExternalItems: async () => [
			{
				items: [
					{ name: 'a.txt', size: 1, source: { kind: 'path', path: 'a.txt' } },
				],
				to: null,
			},
		],
		listContacts: async () => [],
		listNearby: async () => [],
		listOutbox: async () => [],
		listHistory: async () => [],
		send: async () => ({ transfer: 't1', queued: [] }),
	} as unknown as WaftClient
	render(
		<MemoryRouter
			initialEntries={[{ pathname: '/', state: { request: REQUEST } }]}
		>
			<CoreProvider client={withActivity(client)}>
				<TransfersProvider>
					<SenderProvider>
						<SendPage />
					</SenderProvider>
				</TransfersProvider>
			</CoreProvider>
		</MemoryRouter>
	)
	await settle()
	const publish = (change: Partial<TransferStatus>) =>
		act(() => {
			const status: TransferStatus = {
				id: 't1',
				direction: 'send',
				items: [{ name: 'a.txt', size: 1 }],
				recipients: [{ kind: 'request', link: REQUEST }],
				done: 0,
				total: 1,
				states: { request: { kind: 'transferring' } },
				results: {},
				progress: {},
				routes: {},
				route: null,
				link: null,
				linkExpiresAtMs: null,
				wormholeCode: null,
				cancelling: false,
				outcome: null,
				...change,
			}
			for (const listener of listeners)
				listener({ kind: 'transfers', data: [status] })
		})
	return { publish }
}

describe('Send to a request link in a browser', () => {
	afterEach(cleanup)

	it('says uploads go through a relay and offers the app', async () => {
		await openRequest()
		expect(screen.getByText('Browser uploads are slower')).toBeTruthy()
		expect(screen.getByText('Get the Waft app')).toBeTruthy()
		expect(
			screen
				.getByRole('link', { name: 'Open in the Waft app', hidden: true })
				.getAttribute('href')
		).toBe('waft://request#a.b.U2Ft')
	})

	it('asks to keep the tab open while it uploads, not that it keeps going', async () => {
		const { publish } = await openRequest()
		fireEvent.click(screen.getByRole('button', { name: /^Send to / }))
		await settle()
		publish({})
		expect(screen.getByText(/Keep this tab open/)).toBeTruthy()
		expect(screen.queryByText(/You can leave this screen/)).toBeNull()

		publish({
			states: { request: { kind: 'done' } },
			results: { request: { delivery: 'delivered', items: null } },
			outcome: { kind: 'completed' },
		})
		expect(screen.queryByText(/Keep this tab open/)).toBeNull()
		expect(screen.getByText('Get the Waft app')).toBeTruthy()
	})
})
