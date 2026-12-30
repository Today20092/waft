import { act, cleanup, fireEvent, render, screen } from '@testing-library/react'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { ToastProvider } from '@/components/ui/toast'
import type { WaftClient } from '@/core/client'
import { CoreProvider } from '@/core/react'
import { HoldSends } from './HoldSends'

vi.mock('@/lib/platform', async (original) => ({
	...(await original<typeof import('@/lib/platform')>()),
	IS_TAURI: true,
}))
// Node's own `localStorage` hides jsdom's; give the question a plain one.
const stored = new Map<string, string>()
vi.stubGlobal('localStorage', {
	getItem: (key: string) => stored.get(key) ?? null,
	setItem: (key: string, value: string) => stored.set(key, value),
})
/** What the core saved: it outlives a launch, also when `localStorage` doesn't (#933). */
const saved: Record<string, unknown> = {}
const clearSaved = () => {
	for (const key of Object.keys(saved)) delete saved[key]
}
const patchSettings = () =>
	vi.fn(async (patch: object) => Object.assign(saved, patch))

const phone = { id: 'p', name: 'Phone', kind: 'myDevice', blocked: false }

async function open({
	contacts = [phone] as object[],
	settings = {},
	login = true,
	available = true,
} = {}) {
	const client = {
		onEvent: () => () => {},
		getSettings: async () => ({
			holdForMyDevices: false,
			holdForContacts: false,
			holdTurnedOnBy: null,
			holdLimitBytes: 10 * 2 ** 30,
			...settings,
			...saved,
		}),
		listContacts: async () => contacts,
		holding: async () => ({
			available,
			items: [],
			usedBytes: 0,
			maxLimitBytes: null,
			folderMissing: false,
		}),
		patchSettings: patchSettings(),
		openAtLogin: async () => login,
		setOpenAtLogin: vi.fn(async (on: boolean) => on),
	}
	render(
		<CoreProvider client={client as unknown as WaftClient}>
			<ToastProvider>
				<MemoryRouter>
					<HoldSends offer />
				</MemoryRouter>
			</ToastProvider>
		</CoreProvider>
	)
	await act(async () => {})
	return client
}

const offer = () => screen.queryByText(/^Keep sends for your devices/)
const manage = () =>
	screen.queryByRole('button', { name: 'Manage holding settings' })

describe('Hold sends on People', () => {
	afterEach(() => {
		cleanup()
		stored.clear()
		clearSaved()
	})

	it('offers once when a device is linked; yes turns it on for my devices', async () => {
		const client = await open()
		expect(manage()).toBeNull()
		await act(async () =>
			fireEvent.click(screen.getByRole('button', { name: 'Hold sends' }))
		)
		expect(client.patchSettings).toHaveBeenCalledWith({
			holdForMyDevices: true,
		})
		// The row takes the card's place, and the keyboard's.
		expect(offer()).toBeNull()
		expect(document.activeElement).toBe(manage())
		cleanup()
		await open()
		expect(offer()).toBeNull()
	})

	it('Not now changes nothing and leaves the row', async () => {
		const client = await open()
		fireEvent.click(screen.getByRole('button', { name: 'Not now' }))
		expect(client.patchSettings.mock.calls).toEqual([[{ askedToHold: true }]])
		expect(offer()).toBeNull()
		expect(manage()).not.toBeNull()
	})

	it.each<[string, Parameters<typeof open>[0]]>([
		['no device is linked', { contacts: [] }],
		['another of mine holds', { contacts: [{ ...phone, holds: true }] }],
		['this one holds', { settings: { holdForContacts: true } }],
	])('shows only the row when %s', async (_, given) => {
		await open(given)
		expect(offer()).toBeNull()
		expect(manage()).not.toBeNull()
	})

	it('shows nothing where holding is unavailable', async () => {
		await open({ available: false })
		expect(offer()).toBeNull()
		expect(manage()).toBeNull()
	})

	it('offers Open at login while it holds with that off', async () => {
		const client = await open({
			settings: { holdForMyDevices: true, holdTurnedOnBy: 'Pixel 8' },
			login: false,
		})
		expect(screen.getByText('Turned on from Pixel 8')).not.toBeNull()
		expect(screen.getByText('Only works while Waft is open.')).not.toBeNull()
		await act(async () =>
			fireEvent.click(screen.getByRole('button', { name: 'Open at login' }))
		)
		expect(client.setOpenAtLogin).toHaveBeenCalledWith(true)
		expect(screen.queryByText('Only works while Waft is open.')).toBeNull()
	})
})
