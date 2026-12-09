import {
	act,
	cleanup,
	fireEvent,
	render,
	screen,
	waitFor,
} from '@testing-library/react'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { WhatsNewProvider } from '@/components/sections/WhatsNewSheet'
import { ToastProvider } from '@/components/ui/toast'
import type { WaftClient } from '@/core/client'
import { CoreProvider } from '@/core/react'
import type { UpdateInfo } from '@/core/types'
import { SettingsPage } from './settings'

// The installed app: desktop unless a test says otherwise.
const platform = vi.hoisted(() => ({
	desktop: true,
	android: false,
	playServices: true,
}))
vi.mock('@/lib/platform', async (original) => ({
	...(await original<typeof import('@/lib/platform')>()),
	get IS_TAURI() {
		return platform.desktop
	},
	get IS_WEB() {
		return !platform.desktop
	},
	get IS_ANDROID() {
		return platform.android
	},
	get IS_MOBILE() {
		return platform.android
	},
}))

const settle = () => act(async () => {})

// jsdom has no PointerEvent; Base UI's Switch builds one on click.
globalThis.PointerEvent ??= MouseEvent as typeof PointerEvent

const newer = (
	version: string,
	downloadUrl: string | null = null,
	more: Partial<UpdateInfo> = {}
): UpdateInfo => ({
	version,
	available: true,
	downloadUrl,
	state: null,
	manualOnly: null,
	justUpdated: false,
	overdue: false,
	...more,
})

async function openSettings(
	update: UpdateInfo | null,
	installUpdate = vi.fn(async () => null),
	setOpenAtLogin = vi.fn(async (on: boolean) => on),
	installUpdatesAutomatically?: boolean
) {
	const checkForUpdate = vi.fn(async () => update)
	const patchSettings = vi.fn(async () => ({}))
	const client = {
		onEvent: () => () => {},
		onUpdate: () => () => {},
		patchSettings,
		getSettings: async () => ({
			discoverability: 'everyone',
			downloadDir: { kind: 'default' },
			autoAcceptFromMyDevices: false,
			notifications: true,
			sounds: true,
			haptics: true,
			theme: 'system',
			accent: 'periwinkle',
			installUpdatesAutomatically,
			wakeByPush: true,
		}),
		permissions: async () => ({
			notifications: 'granted',
			localNetwork: null,
			pushWake: platform.android && platform.playServices,
		}),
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
				<WhatsNewProvider>
					<MemoryRouter>
						<SettingsPage />
					</MemoryRouter>
				</WhatsNewProvider>
			</ToastProvider>
		</CoreProvider>
	)
	await settle()
	return { checkForUpdate, installUpdate, setOpenAtLogin, patchSettings }
}

describe('Settings → What’s new', () => {
	afterEach(() => vi.unstubAllGlobals())

	it('opens the sheet with the release notes', async () => {
		const fetch = vi.fn(async () => Response.json([]))
		vi.stubGlobal('fetch', fetch)
		await openSettings(null)
		fireEvent.click(screen.getByRole('button', { name: /What's new/ }))
		await waitFor(() => expect(fetch).toHaveBeenCalledOnce())
		expect(screen.getByRole('dialog', { name: "What's new" })).not.toBeNull()
	})
})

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
		await openSettings(newer('0.8.0', null, { available: false }))

		expect(screen.getByText(/Up to date/)).not.toBeNull()
		expect(screen.queryByText(/Update available/)).toBeNull()
		expect(
			screen.queryByRole('button', { name: 'Restart to update' })
		).toBeNull()
	})

	it('checks now on request and says it just checked', async () => {
		const { checkForUpdate } = await openSettings(
			newer('0.8.0', null, { available: false })
		)

		fireEvent.click(screen.getByRole('button', { name: 'Check now' }))
		await settle()
		expect(checkForUpdate).toHaveBeenLastCalledWith(true)
		expect(screen.getByText(/checked just now/)).not.toBeNull()
	})

	it('shows a newer version found by Check now', async () => {
		const { checkForUpdate } = await openSettings(
			newer('0.8.0', null, { available: false })
		)
		checkForUpdate.mockImplementation(async () => newer('9.9.0'))

		fireEvent.click(screen.getByRole('button', { name: 'Check now' }))
		await settle()
		expect(screen.getByText(/Update available: 9\.9\.0/)).not.toBeNull()
		expect(screen.queryByRole('button', { name: 'Check now' })).toBeNull()
	})

	it('says when Check now could not reach the feed', async () => {
		const { checkForUpdate } = await openSettings(
			newer('0.8.0', null, { available: false })
		)
		checkForUpdate.mockImplementation(async () => {
			throw new Error('offline')
		})

		fireEvent.click(screen.getByRole('button', { name: 'Check now' }))
		await settle()
		expect(screen.getByText(/Couldn't check/)).not.toBeNull()
		expect(screen.getByRole('button', { name: 'Check now' })).not.toBeNull()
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

	it('says a downloaded update installs by itself, with a quiet restart', async () => {
		const { installUpdate } = await openSettings(
			newer('9.9.0', null, { state: { kind: 'ready' } }),
			undefined,
			undefined,
			true
		)

		expect(screen.getByText(/9\.9\.0 is ready/)).not.toBeNull()
		expect(
			screen.queryByRole('button', { name: 'Restart to update' })
		).toBeNull()
		fireEvent.click(screen.getByRole('button', { name: 'Restart now' }))
		expect(installUpdate).toHaveBeenCalledOnce()
	})

	it('shows the download while it runs', async () => {
		await openSettings(
			newer('9.9.0', null, { state: { kind: 'downloading' } }),
			undefined,
			undefined,
			true
		)

		expect(screen.getByText('Downloading Waft 9.9.0…')).not.toBeNull()
		expect(screen.queryByRole('button', { name: 'Restart now' })).toBeNull()
	})

	it('keeps the restart flow when the setting is off', async () => {
		const { patchSettings } = await openSettings(
			newer('9.9.0', null, { state: { kind: 'ready' } }),
			undefined,
			undefined,
			true
		)
		const toggle = screen.getByRole('switch', {
			name: 'Install updates automatically',
		})
		fireEvent.click(toggle)
		expect(patchSettings).toHaveBeenCalledWith({
			installUpdatesAutomatically: false,
		})
		cleanup()

		await openSettings(
			newer('9.9.0', null, { state: { kind: 'ready' } }),
			undefined,
			undefined,
			false
		)
		expect(
			screen.getByRole('button', { name: 'Restart to update' })
		).not.toBeNull()
	})

	it('offers to try again after a failed update', async () => {
		const { installUpdate } = await openSettings(
			newer('9.9.0', null, {
				state: { kind: 'failed', reason: 'signature mismatch' },
			}),
			undefined,
			undefined,
			true
		)

		expect(screen.getByText("Couldn't update to Waft 9.9.0")).not.toBeNull()
		fireEvent.click(screen.getByRole('button', { name: 'Try again' }))
		expect(installUpdate).toHaveBeenCalledOnce()
	})

	it('disables the setting where installing needs an administrator', async () => {
		const reason =
			'Installed from a package, which needs an administrator to update.'
		await openSettings(
			newer('9.9.0', null, { state: { kind: 'ready' }, manualOnly: reason }),
			undefined,
			undefined,
			true
		)

		const toggle = screen.getByRole('switch', {
			name: 'Install updates automatically',
		})
		expect(
			toggle.getAttribute('aria-disabled') ??
				toggle.getAttribute('data-disabled')
		).not.toBeNull()
		expect(screen.getByText(reason)).not.toBeNull()
		expect(
			screen.getByRole('button', { name: 'Restart to update' })
		).not.toBeNull()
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

describe('Wake by push', () => {
	afterEach(() => {
		cleanup()
		platform.android = false
		platform.playServices = true
	})

	const toggle = () => screen.queryByRole('switch', { name: /Wake by push/ })

	it('is on by default on Android and turns off through the core', async () => {
		platform.android = true
		const { patchSettings } = await openSettings(null)

		expect(toggle()?.getAttribute('aria-checked')).toBe('true')
		fireEvent.click(toggle() as HTMLElement)
		await settle()
		expect(patchSettings).toHaveBeenCalledWith({ wakeByPush: false })
	})

	it('is not offered on a desktop', async () => {
		await openSettings(null)

		expect(toggle()).toBeNull()
	})

	it('is not offered on Android without Play services', async () => {
		platform.android = true
		platform.playServices = false
		await openSettings(null)

		expect(toggle()).toBeNull()
	})
})

describe('Sounds', () => {
	afterEach(cleanup)

	it('is on by default and turns off through the core', async () => {
		const { patchSettings } = await openSettings(null)
		const toggle = screen.getByRole('switch', { name: /Sounds/ })

		expect(toggle.getAttribute('aria-checked')).toBe('true')
		fireEvent.click(toggle)
		await settle()
		expect(patchSettings).toHaveBeenCalledWith({ sounds: false })
	})
})

describe('Haptics', () => {
	afterEach(() => {
		cleanup()
		platform.android = false
		platform.desktop = true
	})

	const toggle = () => screen.queryByRole('switch', { name: /Haptics/ })

	it('is on by default on a phone and turns off through the core', async () => {
		platform.android = true
		const { patchSettings } = await openSettings(null)

		expect(toggle()?.getAttribute('aria-checked')).toBe('true')
		fireEvent.click(toggle() as HTMLElement)
		await settle()
		expect(patchSettings).toHaveBeenCalledWith({ haptics: false })
	})

	it('is not offered on a desktop or in a browser tab', async () => {
		await openSettings(null)
		expect(toggle()).toBeNull()
		cleanup()
		platform.desktop = false
		await openSettings(null)
		expect(toggle()).toBeNull()
	})
})
