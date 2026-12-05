import { act, cleanup, fireEvent, render, screen } from '@testing-library/react'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { ToastProvider } from '@/components/ui/toast'
import type { WaftClient } from '@/core/client'
import { CoreProvider } from '@/core/react'
import { SettingsPage } from './settings'

// The installed app: desktop unless a test says otherwise.
const platform = vi.hoisted(() => ({ desktop: true }))
vi.mock('@/lib/platform', async (original) => ({
	...(await original<typeof import('@/lib/platform')>()),
	get IS_TAURI() {
		return platform.desktop
	},
	get IS_WEB() {
		return !platform.desktop
	},
	IS_ANDROID: false,
}))

const settle = () => act(async () => {})

// jsdom has no PointerEvent; Base UI's Switch builds one on click.
globalThis.PointerEvent ??= MouseEvent as typeof PointerEvent

const newer = (version: string, downloadUrl: string | null = null) => ({
	version,
	available: true,
	downloadUrl,
})

async function openSettings(
	update: {
		version: string
		available: boolean
		downloadUrl: string | null
	} | null,
	installUpdate = vi.fn(async () => null),
	setOpenAtLogin = vi.fn(async (on: boolean) => on)
) {
	const checkForUpdate = vi.fn(async () => update)
	const client = {
		onEvent: () => () => {},
		getSettings: async () => ({
			discoverability: 'everyone',
			downloadDir: { kind: 'default' },
			autoAcceptFromMyDevices: false,
			notifications: true,
			theme: 'system',
			accent: 'periwinkle',
		}),
		permissions: async () => ({ notifications: 'granted', localNetwork: null }),
		checkForUpdate,
		installUpdate,
		openAtLogin: async () => false,
		holding: async () => ({
			available: false,
			items: [],
			usedBytes: 0,
			maxLimitBytes: null,
			folderMissing: false,
		}),
		setOpenAtLogin,
	} as unknown as WaftClient
	render(
		<CoreProvider client={client}>
			<ToastProvider>
				<MemoryRouter>
					<SettingsPage />
				</MemoryRouter>
			</ToastProvider>
		</CoreProvider>
	)
	await settle()
	return { checkForUpdate, installUpdate, setOpenAtLogin }
}

describe('Settings updates', () => {
	afterEach(() => {
		cleanup()
		platform.desktop = true
	})

	it('offers a newer version and installs it on request', async () => {
		const { installUpdate } = await openSettings(newer('9.9.0'))

		expect(screen.getByText(/Update available/)).not.toBeNull()
		expect(screen.getByText(/9\.9\.0/)).not.toBeNull()
		fireEvent.click(screen.getByRole('button', { name: 'Restart to update' }))
		expect(installUpdate).toHaveBeenCalledOnce()
	})

	it('says when Waft is up to date', async () => {
		await openSettings({
			version: '0.8.0',
			available: false,
			downloadUrl: null,
		})

		expect(screen.getByText(/Up to date/)).not.toBeNull()
		expect(screen.queryByText(/Update available/)).toBeNull()
		expect(
			screen.queryByRole('button', { name: 'Restart to update' })
		).toBeNull()
	})

	it('does not look for updates in a browser tab', async () => {
		platform.desktop = false
		const { checkForUpdate } = await openSettings(newer('9.9.0'))

		expect(checkForUpdate).not.toHaveBeenCalled()
		expect(screen.queryByText(/Update available/)).toBeNull()
	})

	it('offers a download, not a restart, for an install updated by hand', async () => {
		const { installUpdate } = await openSettings(
			newer('9.9.0', 'https://github.com/Today20092/waft/releases/latest')
		)

		expect(screen.getByRole('button', { name: 'Download' })).not.toBeNull()
		expect(
			screen.queryByRole('button', { name: 'Restart to update' })
		).toBeNull()
		expect(installUpdate).not.toHaveBeenCalled()
	})

	it('shows no update state where nothing is checked', async () => {
		await openSettings(null)

		expect(screen.queryByText(/Up to date/)).toBeNull()
		expect(screen.queryByText(/Update available/)).toBeNull()
	})
})

describe('Open at login', () => {
	afterEach(() => {
		cleanup()
		platform.desktop = true
	})

	const toggle = () => screen.getByRole('switch', { name: /Open at login/ })

	it('turns opening at login on through the OS', async () => {
		const { setOpenAtLogin } = await openSettings(null)

		expect(toggle().getAttribute('aria-checked')).toBe('false')
		fireEvent.click(toggle())
		await settle()
		expect(setOpenAtLogin).toHaveBeenCalledWith(true)
		expect(toggle().getAttribute('aria-checked')).toBe('true')
	})

	it('switches back and says so when the OS refuses', async () => {
		await openSettings(
			null,
			undefined,
			vi.fn(async () => {
				throw { kind: 'platform', reason: 'denied' }
			})
		)

		fireEvent.click(toggle())
		await settle()
		expect(toggle().getAttribute('aria-checked')).toBe('false')
		expect(screen.getByText("That didn't work")).not.toBeNull()
	})

	it('is not offered in a browser tab', async () => {
		platform.desktop = false
		await openSettings(null)

		expect(screen.queryByRole('switch', { name: /Open at login/ })).toBeNull()
	})
})
