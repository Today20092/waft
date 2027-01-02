import {
	act,
	cleanup,
	fireEvent,
	render,
	screen,
	waitFor,
} from '@testing-library/react'
import { MemoryRouter, Route, Routes } from 'react-router-dom'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { ThemeSync } from '@/components/layouts/RootLayout'
import { WhatsNewProvider } from '@/components/sections/WhatsNewSheet'
import { ToastProvider } from '@/components/ui/toast'
import type { WaftClient } from '@/core/client'
import { CoreProvider } from '@/core/react'
import type { Holding, Settings, UpdateInfo } from '@/core/types'
import { HoldingPage } from './holding'
import { SettingsPage } from './settings'

// What the core says this device holds; a test sets it before opening Settings.
const noHolding: Holding = {
	available: false,
	items: [],
	usedBytes: 0,
	maxLimitBytes: null,
	folderMissing: false,
}
let holdingNow = noHolding
let holdOn = false

// The installed app: desktop unless a test says otherwise.
const platform = vi.hoisted(() => ({
	desktop: true,
	android: false,
	playServices: true,
	// Bluetooth's permission now, and after the system asked.
	bluetooth: [null, null] as (string | null)[],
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
	/** What a check answers; an Error is thrown. */
	update: UpdateInfo | null | Error,
	installUpdate = vi.fn(async () => null),
	setOpenAtLogin = vi.fn(async (on: boolean) => on),
	installUpdatesAutomatically?: boolean,
	notify: Partial<Settings> = {},
	openAtLogin = vi.fn(async () => false)
) {
	const checkForUpdate = vi.fn(async () => {
		if (update instanceof Error) throw update
		return update
	})
	const patchSettings = vi.fn(async () => ({}))
	const deviceAccent = vi.fn<WaftClient['deviceAccent']>(async () => null)
	const moveHeldDir = vi.fn(async () => {})
	const client = {
		deviceAccent,
		pickFolder: async () => 'D:/Held',
		moveHeldDir,
		listContacts: async () => [],
		myDevice: async () => ({
			name: 'Studio PC',
			id: 'me',
			deviceKind: 'computer',
		}),
		onEvent: () => () => {},
		onUpdate: () => () => {},
		onHotspotStopped: () => () => {},
		patchSettings,
		getSettings: async () => ({
			discoverability: 'everyone',
			downloadDir: { kind: 'default' },
			autoAcceptFromMyDevices: false,
			notifications: true,
			notifyAttentionOnly: false,
			notifyPrivate: false,
			sounds: true,
			haptics: true,
			theme: 'system',
			accent: 'periwinkle',
			deviceColors: false,
			installUpdatesAutomatically,
			wakeByPush: true,
			bluetoothNearby: false,
			relays: [],
			holdForMyDevices: holdOn,
			holdForContacts: false,
			holdRightAway: false,
			holdLimitBytes: 10 * 2 ** 30,
			holdKeepDays: 7,
			heldDir: null,
			...notify,
		}),
		askPermission: async () => {
			platform.bluetooth = [platform.bluetooth[1], platform.bluetooth[1]]
			return client.permissions()
		},
		permissions: async () => ({
			notifications:
				(globalThis.Notification?.permission as string) === 'denied'
					? 'blocked'
					: 'granted',
			localNetwork: null,
			bluetooth: platform.bluetooth[0],
			pushWake: platform.android && platform.playServices,
		}),
		checkForUpdate,
		installUpdate,
		recentLog: async () => 'the log',
		openAtLogin,
		holding: async () => holdingNow,
		setOpenAtLogin,
	} as unknown as WaftClient
	render(
		<CoreProvider client={client}>
			<ToastProvider>
				<WhatsNewProvider>
					<MemoryRouter initialEntries={['/settings']}>
						<ThemeSync>
							<Routes>
								<Route path="/settings/holding" element={<HoldingPage />} />
								<Route path="*" element={<SettingsPage />} />
							</Routes>
						</ThemeSync>
					</MemoryRouter>
				</WhatsNewProvider>
			</ToastProvider>
		</CoreProvider>
	)
	await settle()
	return {
		deviceAccent,
		checkForUpdate,
		installUpdate,
		setOpenAtLogin,
		patchSettings,
		moveHeldDir,
	}
}

function showNotifications() {
	fireEvent.click(screen.getByRole('button', { name: /Notifications/ }))
}
async function openAbout(...args: Parameters<typeof openSettings>) {
	const actions = await openSettings(...args)
	fireEvent.click(screen.getByText('About Waft'))
	return actions
}

describe('Appearance', () => {
	afterEach(cleanup)

	it('keeps colour and brightness independent and hides unavailable device colours', async () => {
		const { patchSettings } = await openSettings(null)
		fireEvent.click(screen.getByText('Appearance'))
		expect(screen.queryByRole('radio', { name: 'Device colours' })).toBeNull()
		expect(
			screen.getByRole('radio', { name: 'Periwinkle', checked: true })
		).toBeTruthy()
		fireEvent.click(screen.getByRole('radio', { name: 'Teal' }))
		expect(patchSettings).toHaveBeenLastCalledWith({
			accent: 'teal',
			deviceColors: false,
		})
		fireEvent.click(screen.getByRole('radio', { name: 'Dark' }))
		expect(patchSettings).toHaveBeenLastCalledWith({ theme: 'dark' })
	})

	it('follows device changes and falls back to the saved colour on failure', async () => {
		const { deviceAccent, patchSettings } = await openSettings(
			null,
			undefined,
			undefined,
			undefined,
			{
				accent: 'rose',
				theme: 'light',
				deviceColors: true,
			}
		)
		fireEvent.click(screen.getByText('Appearance'))
		const root = document.documentElement
		expect(root.dataset.palette).toBe('rose')
		expect(screen.getByText(/Device colour unavailable/)).toBeTruthy()
		deviceAccent.mockResolvedValueOnce([0, 255, 0])
		fireEvent.focus(window)
		await settle()
		expect(root.dataset.palette).toBe('device')
		expect(root.dataset.theme).toBe('light')
		expect(Number(root.style.getPropertyValue('--device-hue'))).toBeCloseTo(
			142.5,
			2
		)
		expect(
			screen.getByRole('radio', { name: 'Device colours', checked: true })
		).toBeTruthy()
		deviceAccent.mockRejectedValueOnce(new Error('No device colour'))
		fireEvent.focus(window)
		await settle()
		expect(root.dataset.palette).toBe('rose')
		expect(root.style.getPropertyValue('--device-hue')).toBe('')
		expect(patchSettings).not.toHaveBeenCalled()
		fireEvent.click(screen.getByRole('radio', { name: 'Rose' }))
		expect(patchSettings).toHaveBeenCalledWith({
			accent: 'rose',
			deviceColors: false,
		})
	})
})

describe('Settings overview', () => {
	afterEach(cleanup)
	it('changes who can find me independently of automatic acceptance', async () => {
		const { patchSettings } = await openSettings(null)
		expect(screen.queryByText('Lock screen preview')).toBeNull()
		fireEvent.click(screen.getByRole('radio', { name: 'Contacts only' }))
		expect(patchSettings).toHaveBeenCalledWith({
			discoverability: 'contactsOnly',
		})
		fireEvent.click(screen.getByRole('switch', { name: 'Auto-accept files' }))
		expect(patchSettings).toHaveBeenLastCalledWith({
			autoAcceptFromMyDevices: true,
		})
	})
	it('shows the saved folder and allows returning to Downloads', async () => {
		const { patchSettings } = await openSettings(
			null,
			undefined,
			undefined,
			undefined,
			{ downloadDir: { kind: 'path', path: '/home/Photos' } }
		)
		fireEvent.click(
			screen.getByRole('button', { name: /Save files to.*Photos/ })
		)
		fireEvent.click(screen.getByRole('radio', { name: 'Downloads' }))
		expect(patchSettings).toHaveBeenCalledWith({
			downloadDir: { kind: 'default' },
		})
		showNotifications()
		expect(screen.queryByRole('radio', { name: 'Other folder…' })).toBeNull()
	})
	it('hides sample names and keeps the size in private notifications', async () => {
		await openSettings(null, undefined, undefined, undefined, {
			notifyPrivate: true,
		})
		showNotifications()
		expect(screen.getByText('Photo received from a contact')).toBeTruthy()
		expect(screen.getByText('3.2 MB')).toBeTruthy()
		expect(screen.queryByText(/Sara|Beach.jpg/)).toBeNull()
	})
})

describe('Settings → What’s new', () => {
	afterEach(() => {
		cleanup()
		vi.unstubAllGlobals()
	})

	it('opens the sheet with the release notes', async () => {
		const fetch = vi.fn(async () => Response.json([]))
		vi.stubGlobal('fetch', fetch)
		await openAbout(null)
		fireEvent.click(screen.getByRole('button', { name: /What's new/ }))
		await waitFor(() => expect(fetch).toHaveBeenCalledOnce())
		expect(screen.getByRole('dialog', { name: "What's new" })).not.toBeNull()
	})
})

describe('Settings → Bluetooth', () => {
	afterEach(() => {
		cleanup()
		platform.bluetooth = [null, null]
	})
	const name = /Find phones over Bluetooth/
	const turnOn = async (now: string, asked: string) => {
		platform.bluetooth = [now, asked]
		const { patchSettings } = await openSettings(null)
		fireEvent.click(screen.getByText('Connections'))
		fireEvent.click(screen.getByRole('switch', { name }))
		await settle()
		return patchSettings
	}

	it('turns on once the system allows it', async () => {
		const patch = await turnOn('ask', 'granted')
		expect(patch).toHaveBeenCalledWith({ bluetoothNearby: true })
	})

	it('stays off when the user refuses', async () => {
		expect(await turnOn('ask', 'blocked')).not.toHaveBeenCalled()
	})

	it('is greyed out on an old phone, and absent elsewhere', async () => {
		platform.bluetooth = ['unsupported', 'unsupported']
		await openSettings(null)
		fireEvent.click(screen.getByText('Connections'))
		const row = screen.getByRole('switch', { name })
		expect(row.getAttribute('aria-disabled')).toBe('true')
		cleanup()
		platform.bluetooth = [null, null]
		await openSettings(null)
		expect(screen.queryByText('Connections')).toBeNull()
		expect(screen.queryByRole('switch', { name })).toBeNull()
	})
})

describe('Settings → Notifications', () => {
	afterEach(() => {
		cleanup()
		vi.unstubAllGlobals()
		platform.desktop = true
	})
	const open = async (notify: Partial<Settings>) => {
		const actions = await openSettings(
			null,
			undefined,
			undefined,
			undefined,
			notify
		)
		showNotifications()
		return actions
	}
	const chosen = () =>
		['All transfers', 'Needs attention', 'Off'].filter((name) =>
			screen
				.getAllByRole('radio', { name })
				.some((r) => r.getAttribute('aria-checked') === 'true')
		)

	it('keeps an off from before there were three choices', async () => {
		const { patchSettings } = await open({ notifications: false })
		fireEvent.click(
			screen.getByRole('switch', { name: 'Hide names in notifications' })
		)
		expect(patchSettings).toHaveBeenCalledWith({ notifyPrivate: true })
		expect(chosen()).toContain('Off')
		expect(screen.queryByText(/Sara|Beach.jpg/)).toBeNull()
		expect(chosen()).not.toContain('All transfers')
	})

	it('saves each choice and private wording', async () => {
		const { patchSettings } = await open({})
		expect(chosen()).toContain('All transfers')
		fireEvent.click(screen.getByRole('radio', { name: 'Needs attention' }))
		await settle()
		expect(patchSettings).toHaveBeenLastCalledWith({
			notifications: true,
			notifyAttentionOnly: true,
		})
		fireEvent.click(
			screen.getByRole('switch', { name: 'Hide names in notifications' })
		)
		expect(patchSettings).toHaveBeenLastCalledWith({ notifyPrivate: true })
	})

	it('shows no sample when the device blocks an enabled alert', async () => {
		vi.stubGlobal('Notification', { permission: 'denied' })
		await open({})
		expect(
			screen.getByRole('button', { name: /Notifications\s*Blocked/ })
		).toBeTruthy()
		expect(screen.queryByText(/Sara|Beach.jpg/)).toBeNull()
		expect(
			screen.getByText(/Allow notifications under Permissions/)
		).toBeTruthy()
	})

	it('stays off, and says why, when the browser refuses', async () => {
		platform.desktop = false
		vi.stubGlobal('Notification', { permission: 'denied' })
		const { patchSettings } = await open({ notifications: false })
		expect(screen.getByText(/Your browser blocks/)).not.toBeNull()
		fireEvent.click(screen.getByRole('radio', { name: 'All transfers' }))
		await settle()
		expect(patchSettings).toHaveBeenLastCalledWith({
			notifications: false,
			notifyAttentionOnly: false,
		})
	})
})

describe('Settings updates', () => {
	afterEach(() => {
		cleanup()
		platform.desktop = true
		platform.android = false
	})

	it('offers a newer version and installs it on request', async () => {
		const { installUpdate } = await openAbout(newer('9.9.0'))

		expect(screen.getByText(/Update available/)).not.toBeNull()
		expect(screen.getByText(/9\.9\.0/)).not.toBeNull()
		fireEvent.click(screen.getByRole('button', { name: 'Restart to update' }))
		expect(installUpdate).toHaveBeenCalledOnce()
	})

	it('says when Waft is up to date', async () => {
		await openAbout(newer('0.8.0', null, { available: false }))

		expect(screen.getByText(/Up to date/)).not.toBeNull()
		expect(screen.queryByText(/Update available/)).toBeNull()
		expect(
			screen.queryByRole('button', { name: 'Restart to update' })
		).toBeNull()
	})

	it('checks now on request and says it just checked', async () => {
		const { checkForUpdate } = await openAbout(
			newer('0.8.0', null, { available: false })
		)

		fireEvent.click(screen.getByRole('button', { name: 'Check now' }))
		await settle()
		expect(checkForUpdate).toHaveBeenLastCalledWith(true)
		expect(screen.getByText(/checked just now/)).not.toBeNull()
	})

	it('shows a newer version found by Check now', async () => {
		const { checkForUpdate } = await openAbout(
			newer('0.8.0', null, { available: false })
		)
		checkForUpdate.mockImplementation(async () => newer('9.9.0'))

		fireEvent.click(screen.getByRole('button', { name: 'Check now' }))
		await settle()
		expect(screen.getByText(/Update available: 9\.9\.0/)).not.toBeNull()
		expect(screen.queryByRole('button', { name: 'Check now' })).toBeNull()
	})

	it('says when Check now could not reach the feed', async () => {
		const { checkForUpdate } = await openAbout(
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
		const { checkForUpdate } = await openAbout(newer('9.9.0'))

		expect(checkForUpdate).not.toHaveBeenCalled()
		expect(screen.queryByText(/Update available/)).toBeNull()
	})

	it('offers a download, not a restart, for an install updated by hand', async () => {
		const { installUpdate } = await openAbout(
			newer('9.9.0', 'https://github.com/Today20092/waft/releases/latest')
		)

		expect(screen.getByRole('button', { name: 'Download' })).not.toBeNull()
		expect(
			screen.queryByRole('button', { name: 'Restart to update' })
		).toBeNull()
		expect(installUpdate).not.toHaveBeenCalled()
	})

	it('says a downloaded update installs by itself, with a quiet restart', async () => {
		const { installUpdate } = await openAbout(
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
		await openAbout(
			newer('9.9.0', null, { state: { kind: 'downloading', percent: null } }),
			undefined,
			undefined,
			true
		)

		expect(screen.getByText('Downloading 9.9.0…')).not.toBeNull()
		expect(screen.queryByRole('button', { name: 'Restart now' })).toBeNull()
	})

	it('keeps the restart flow when the setting is off', async () => {
		const { patchSettings } = await openAbout(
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

		await openAbout(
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

		expect(screen.getByText("Couldn't update").closest('summary')).toBeTruthy()
		fireEvent.click(screen.getByText('About Waft'))
		expect(screen.getByText("Couldn't update to Waft 9.9.0")).not.toBeNull()
		fireEvent.click(screen.getByRole('button', { name: 'Try again' }))
		expect(installUpdate).toHaveBeenCalledOnce()
	})

	it('disables the setting where installing needs an administrator', async () => {
		const reason =
			'Installed from a package, which needs an administrator to update.'
		await openAbout(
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

	it('updates an Android APK install in place', async () => {
		platform.android = true
		const { installUpdate } = await openAbout(newer('9.9.0'))

		fireEvent.click(screen.getByRole('button', { name: 'Update' }))
		expect(installUpdate).toHaveBeenCalledOnce()
		expect(screen.queryByRole('button', { name: 'Download' })).toBeNull()
	})

	it('shows how much of the Android update has downloaded', async () => {
		platform.android = true
		await openAbout(
			newer('9.9.0', null, { state: { kind: 'downloading', percent: 42 } })
		)

		expect(screen.getByText('Downloading 9.9.0…')).not.toBeNull()
		expect(screen.getByText('42%')).not.toBeNull()
		const button = screen.getByRole('button', { name: /Update/ })
		expect(button.hasAttribute('disabled')).toBe(true)
	})

	it('offers GitHub as well as Try again when an Android update fails', async () => {
		platform.android = true
		const reason = 'The download was damaged, so Waft deleted it. Try again.'
		const { installUpdate } = await openAbout(
			newer('9.9.0', 'https://github.com/Today20092/waft/releases/latest', {
				state: { kind: 'failed', reason },
			})
		)

		expect(screen.getByText(reason)).not.toBeNull()
		expect(
			screen.getByRole('button', { name: 'Download from GitHub' })
		).not.toBeNull()
		fireEvent.click(screen.getByRole('button', { name: 'Try again' }))
		expect(installUpdate).toHaveBeenCalledOnce()
	})

	it('says an Android check failed, and asks again on Check now', async () => {
		platform.android = true
		const { checkForUpdate } = await openAbout(new Error('offline'))

		expect(screen.getByText(/Couldn't check/)).not.toBeNull()
		fireEvent.click(screen.getByRole('button', { name: 'Check now' }))
		await settle()
		expect(checkForUpdate).toHaveBeenLastCalledWith(true)
		expect(screen.getByText(/Couldn't check/)).not.toBeNull()

		checkForUpdate.mockImplementation(async () =>
			newer('0.8.0', null, { available: false })
		)
		fireEvent.click(screen.getByRole('button', { name: 'Check now' }))
		await settle()
		expect(screen.queryByText(/Couldn't check/)).toBeNull()
		expect(screen.getByText(/checked just now/)).not.toBeNull()
	})

	it('offers no check on a phone whose store updates Waft', async () => {
		platform.android = true
		await openAbout(null)

		expect(screen.queryByText(/Couldn't check/)).toBeNull()
		expect(screen.queryByRole('button', { name: 'Check now' })).toBeNull()
	})

	it('shows no update state where nothing is checked', async () => {
		await openAbout(null)

		expect(screen.queryByText(/Up to date/)).toBeNull()
		expect(screen.queryByText(/Update available/)).toBeNull()
	})
})

describe('Settings → Share log', () => {
	afterEach(() => {
		cleanup()
		platform.desktop = true
	})

	it('opens the log', async () => {
		await openSettings(null)
		fireEvent.click(screen.getByText('Help & feedback'))
		fireEvent.click(screen.getByRole('button', { name: /Share log/ }))
		await settle()
		expect(screen.getByText('the log')).not.toBeNull()
	})

	it('is not offered in a browser tab, which keeps no log', async () => {
		platform.desktop = false
		await openSettings(null)
		fireEvent.click(screen.getByText('Help & feedback'))
		expect(screen.queryByRole('button', { name: /Share log/ })).toBeNull()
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

	it('stays off and says where to allow it when the system has it off', async () => {
		await openSettings(
			null,
			undefined,
			vi.fn(async () => false)
		)

		fireEvent.click(toggle())
		await settle()
		expect(toggle().getAttribute('aria-checked')).toBe('false')
		expect(
			screen.getByText('Your system keeps Waft from opening at login')
		).not.toBeNull()
	})

	it('reads it again when the window comes back from system settings', async () => {
		const openAtLogin = vi.fn(async () => true)
		await openSettings(null, undefined, undefined, undefined, {}, openAtLogin)
		expect(toggle().getAttribute('aria-checked')).toBe('true')

		openAtLogin.mockResolvedValue(false)
		fireEvent.focus(window)
		await settle()
		expect(toggle().getAttribute('aria-checked')).toBe('false')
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
		fireEvent.click(screen.getByText('Connections'))

		expect(toggle()?.getAttribute('aria-checked')).toBe('true')
		expect(screen.getByText(/Google delivers an empty signal/)).toBeTruthy()
		fireEvent.click(toggle() as HTMLElement)
		await settle()
		expect(patchSettings).toHaveBeenCalledWith({ wakeByPush: false })
	})

	it('is not offered on a desktop', async () => {
		await openSettings(null)
		expect(screen.getByRole('button', { name: 'App access' })).toBeTruthy()
		expect(toggle()).toBeNull()
	})

	it('is not offered on Android without Play services', async () => {
		platform.android = true
		platform.playServices = false
		await openSettings(null)
		fireEvent.click(screen.getByText('Connections'))

		expect(toggle()).toBeNull()
	})
})

describe('Sounds', () => {
	afterEach(cleanup)

	it('is on by default and turns off through the core', async () => {
		const { patchSettings } = await openSettings(null)
		showNotifications()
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
		showNotifications()

		expect(toggle()?.getAttribute('aria-checked')).toBe('true')
		fireEvent.click(toggle() as HTMLElement)
		await settle()
		expect(patchSettings).toHaveBeenCalledWith({ haptics: false })
	})

	it('is not offered on a desktop or in a browser tab', async () => {
		await openSettings(null)
		showNotifications()
		expect(toggle()).toBeNull()
		cleanup()
		platform.desktop = false
		await openSettings(null)
		showNotifications()
		expect(toggle()).toBeNull()
	})
})

describe('Holding in Settings', () => {
	afterEach(() => {
		cleanup()
		holdingNow = noHolding
		holdOn = false
	})
	const held = (id: string, forDevice: string) => ({
		id,
		fromDevice: 'phone',
		forDevice,
		size: 2 ** 20,
		expiresAtMs: 0,
		group: 'myDevices' as const,
		copies: [],
	})

	it('is not offered where this device never holds', async () => {
		await openSettings(null)
		expect(screen.queryByRole('button', { name: /Hold sends/ })).toBeNull()
	})

	it('says it is off, then opens its screen and comes back', async () => {
		holdingNow = { ...noHolding, available: true }
		await openSettings(null)
		const row = screen.getByRole('button', { name: /Hold sends/ })
		expect(row.textContent).toContain('Off')

		fireEvent.click(row)
		await settle()
		expect(screen.getByRole('heading', { name: 'Hold sends' })).not.toBeNull()
		expect(screen.getByText('Nothing held right now.')).not.toBeNull()

		fireEvent.click(screen.getByRole('button', { name: /back/i }))
		await settle()
		expect(screen.getByRole('button', { name: /Hold sends/ })).not.toBeNull()
	})

	it('offers only limits that fit and validates a custom retention period', async () => {
		holdingNow = { ...noHolding, available: true, maxLimitBytes: 12 * 2 ** 30 }
		const { patchSettings } = await openSettings(null)
		fireEvent.click(screen.getByRole('button', { name: /Hold sends/ }))
		await settle()
		const tile = screen.getByRole('button', { name: /Storage limit/ })
		fireEvent.click(tile)
		expect(screen.queryByRole('button', { name: '25 GB' })).toBeNull()
		fireEvent.click(screen.getByRole('button', { name: '5 GB' }))
		expect(patchSettings).toHaveBeenCalledWith({ holdLimitBytes: 5 * 2 ** 30 })
		expect(document.activeElement).toBe(tile)
		const days = screen.getByRole('button', { name: /Keep for/ })
		fireEvent.click(days)
		fireEvent.click(screen.getByRole('button', { name: 'Custom' }))
		const input = screen.getByRole('spinbutton')
		fireEvent.change(input, { target: { value: '31' } })
		fireEvent.click(screen.getByRole('button', { name: 'Apply' }))
		expect(patchSettings).toHaveBeenCalledTimes(1)
		fireEvent.change(input, { target: { value: '11' } })
		fireEvent.click(screen.getByRole('button', { name: 'Apply' }))
		expect(patchSettings).toHaveBeenLastCalledWith({ holdKeepDays: 11 })
		expect(document.activeElement).toBe(days)
	})
	it('selects the right delivery even for two copies of the same send', async () => {
		holdingNow = {
			...noHolding,
			available: true,
			items: [held('a', 'laptop'), held('a', 'tablet')],
		}
		await openSettings(null)
		fireEvent.click(screen.getByRole('button', { name: /Hold sends/ }))
		await settle()
		const rows = screen.getAllByRole('button', { name: /→/ })
		expect(rows[0].getAttribute('aria-pressed')).toBe('true')
		fireEvent.click(rows[1])
		expect(rows[0].getAttribute('aria-pressed')).toBe('false')
		expect(rows[1].getAttribute('aria-pressed')).toBe('true')
		expect(screen.getByText('Studio PC')).toBeTruthy()
	})
	it('leaves held files in place until the folder change is confirmed', async () => {
		holdingNow = { ...noHolding, available: true }
		const { moveHeldDir } = await openSettings(null)
		fireEvent.click(screen.getByRole('button', { name: /Hold sends/ }))
		await settle()
		const choose = async () => {
			fireEvent.click(screen.getByRole('button', { name: /Kept in/ }))
			await settle()
		}
		await choose()
		fireEvent.click(screen.getByRole('button', { name: 'Cancel' }))
		await settle()
		expect(moveHeldDir).not.toHaveBeenCalled()
		await choose()
		fireEvent.click(screen.getByRole('button', { name: 'Move and restart' }))
		await settle()
		expect(moveHeldDir).toHaveBeenCalledExactlyOnceWith('D:/Held')
	})
	it('sums up usage and sends while on', async () => {
		holdOn = true
		holdingNow = {
			...noHolding,
			available: true,
			usedBytes: 2 ** 21,
			items: [held('a', 'laptop'), held('b', 'laptop')],
		}
		await openSettings(null)
		expect(
			screen.getByRole('button', { name: /Hold sends/ }).textContent
		).toContain('On · 2.0 MB / 10 GB · 2 sends')
	})

	it('warns instead when the held folder is missing', async () => {
		holdOn = true
		holdingNow = { ...noHolding, available: true, folderMissing: true }
		await openSettings(null)
		expect(
			screen.getByRole('button', { name: /Hold sends/ }).textContent
		).toContain('Held folder unavailable')
	})
})
