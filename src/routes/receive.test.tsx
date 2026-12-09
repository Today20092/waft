import { act, cleanup, fireEvent, render, screen } from '@testing-library/react'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { ToastProvider } from '@/components/ui/toast'
import type { WaftClient } from '@/core/client'
import { WaftError } from '@/core/client'
import { CoreProvider } from '@/core/react'
import { TransfersProvider } from '@/core/transfers'
import type { CoreEvent } from '@/core/types'
import { ReceivePage } from './receive'

// The installed app: desktop unless a test says Android.
const platform = vi.hoisted(() => ({ android: false }))
vi.mock('@/lib/platform', async (original) => ({
	...(await original<typeof import('@/lib/platform')>()),
	IS_TAURI: true,
	IS_WEB: false,
	get IS_ANDROID() {
		return platform.android
	},
}))

const settle = () => act(async () => {})
const button = (name: string) => screen.queryByRole('button', { name })

/** Receives one file and lets the core report it finished. */
async function receiveFile(
	savedTo: string,
	revealInFolder = vi.fn(async (_path: string) => null)
) {
	const listeners = new Set<(event: CoreEvent) => void>()
	const emit = (event: CoreEvent) =>
		act(() => {
			for (const listener of listeners) listener(event)
		})
	const client = {
		onEvent: (listener: (event: CoreEvent) => void) => {
			listeners.add(listener)
			return () => listeners.delete(listener)
		},
		getSettings: async () => ({ downloadDir: { kind: 'default' } }),
		listHistory: async () => [],
		listTransfers: async () => [],
		receive: async () => 't1',
		requestLink: async () => null,
		revealInFolder,
	} as unknown as WaftClient
	render(
		<CoreProvider client={client}>
			<TransfersProvider>
				<ToastProvider>
					<MemoryRouter>
						<ReceivePage />
					</MemoryRouter>
				</ToastProvider>
			</TransfersProvider>
		</CoreProvider>
	)
	fireEvent.change(screen.getByRole('textbox', { name: 'Link or code' }), {
		target: { value: 'ticket' },
	})
	fireEvent.click(screen.getByRole('button', { name: 'Receive' }))
	await settle()

	const items = [{ name: 'a.txt', size: 5 }]
	const outcome = { kind: 'completed' } as const
	emit({
		kind: 'transfers',
		data: [
			{
				id: 't1',
				direction: 'receive',
				items,
				recipients: [],
				done: 5,
				total: 5,
				states: {},
				progress: {},
				routes: {},
				route: null,
				link: null,
				linkExpiresAtMs: null,
				wormholeCode: null,
				outcome,
			},
		],
	})
	emit({
		kind: 'history',
		data: [
			{
				id: 't1',
				direction: 'receive',
				items,
				recipients: [],
				route: null,
				outcome,
				startedAtMs: 0,
				finishedAtMs: 1,
				sources: [],
				savedTo,
				peerName: null,
				missed: [],
				sendAgainTo: [],
				unverified: false,
				alreadyHere: false,
			},
		],
	})
	return { revealInFolder }
}

describe('after a receive', () => {
	afterEach(() => {
		cleanup()
		platform.android = false
	})

	it('shows the received file in its folder', async () => {
		const { revealInFolder } = await receiveFile('C:\\Downloads\\a.txt')
		fireEvent.click(screen.getByRole('button', { name: 'Show in folder' }))
		await settle()
		expect(revealInFolder).toHaveBeenCalledWith('C:\\Downloads\\a.txt')
		expect(button('Done')).not.toBeNull()
	})

	it('says why when the file cannot be opened', async () => {
		await receiveFile(
			'C:\\Downloads\\a.txt',
			vi.fn(async () => {
				throw new WaftError({ kind: 'platform', reason: 'the file is gone' })
			})
		)
		fireEvent.click(screen.getByRole('button', { name: 'Show in folder' }))
		await settle()
		expect(screen.getByText("Couldn't open that")).not.toBeNull()
		expect(screen.getByText(/the file is gone/i)).not.toBeNull()
	})

	it('offers to open what arrived on Android, which cannot reveal it', async () => {
		platform.android = true
		const saved = 'content://media/external/downloads'
		const { revealInFolder } = await receiveFile(saved)
		expect(button('Show in folder')).toBeNull()
		fireEvent.click(screen.getByRole('button', { name: 'Open' }))
		await settle()
		expect(revealInFolder).toHaveBeenCalledWith(saved)
	})
})

describe('Receive idle', () => {
	afterEach(cleanup)

	// ADR 0014: in the apps, say most files need no action here.
	it('says files from contacts and nearby devices arrive on their own', async () => {
		const client = {
			onEvent: () => () => {},
			getSettings: async () => ({ downloadDir: { kind: 'default' } }),
			listHistory: async () => [],
			listTransfers: async () => [],
			requestLink: async () => null,
		} as unknown as WaftClient
		render(
			<CoreProvider client={client}>
				<TransfersProvider>
					<ToastProvider>
						<MemoryRouter>
							<ReceivePage />
						</MemoryRouter>
					</ToastProvider>
				</TransfersProvider>
			</CoreProvider>
		)
		await settle()
		expect(screen.getByText(/arrive on their own/)).not.toBeNull()
	})
})
