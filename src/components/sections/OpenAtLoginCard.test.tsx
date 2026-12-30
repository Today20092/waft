import { act, cleanup, fireEvent, render, screen } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { ToastProvider } from '@/components/ui/toast'
import type { WaftClient } from '@/core/client'
import { CoreProvider } from '@/core/react'
import { OpenAtLoginCard } from './OpenAtLoginCard'
import { SetupSheet } from './SetupSheet'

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
// jsdom has no PointerEvent; Base UI's Switch builds one on click.
globalThis.PointerEvent ??= MouseEvent as typeof PointerEvent

async function launch({ login = false, deviceName = 'Desk', fails = false }) {
	const client = {
		onEvent: () => () => {},
		getSettings: async () => ({ deviceName, ...saved }),
		myDevice: async () => ({ id: 'me', name: deviceName || 'DESKTOP-7Q' }),
		patchSettings: patchSettings(),
		permissions: async () => ({
			notifications: 'ask',
			localNetwork: null,
			bluetooth: null,
			pushWake: false,
		}),
		openAtLogin: async () => login,
		setOpenAtLogin: vi.fn(async (on: boolean) => {
			if (fails) throw new Error('Blocked by policy')
			return on
		}),
	}
	render(
		<CoreProvider client={client as unknown as WaftClient}>
			<ToastProvider>
				<SetupSheet />
				<OpenAtLoginCard />
			</ToastProvider>
		</CoreProvider>
	)
	await act(async () => {})
	return client
}

const card = () => screen.queryByText('Open Waft when you sign in?')
const setup = () => screen.queryByText('Set up Waft')
const click = (name: string) =>
	act(async () => fireEvent.click(screen.getByRole('button', { name })))

describe('Open at login is asked once (#569)', () => {
	afterEach(() => {
		cleanup()
		stored.clear()
		clearSaved()
	})

	it('a new install answers in setup, switched on, and never sees the card', async () => {
		const client = await launch({ deviceName: '' })
		expect(setup()).not.toBeNull()
		expect(card()).toBeNull()
		// A permission is still unanswered, yet finishing is no "Not now".
		await click('Done')
		expect(client.setOpenAtLogin).toHaveBeenCalledWith(true)
		cleanup()
		await launch({ deviceName: '' })
		expect(setup()).toBeNull()
		expect(card()).toBeNull()
	})

	it('stays answered when the web view loses its storage (#933)', async () => {
		await launch({ deviceName: '' })
		await click('Done')
		cleanup()
		stored.clear()
		await launch({ deviceName: '' })
		expect(setup()).toBeNull()
		expect(card()).toBeNull()
	})

	it('switched off in setup, nothing is turned on', async () => {
		const client = await launch({ deviceName: '' })
		fireEvent.click(screen.getByRole('switch', { name: /^Open at login/ }))
		await click('Not now')
		expect(client.setOpenAtLogin).not.toHaveBeenCalled()
	})

	it('closing setup without finishing changes nothing', async () => {
		const client = await launch({ deviceName: '' })
		fireEvent.keyDown(screen.getByRole('dialog'), { key: 'Escape' })
		await act(async () => {})
		expect(saved.askedSetup).toBe(true)
		expect(client.setOpenAtLogin).not.toHaveBeenCalled()
	})

	it('someone already set up gets the card until they answer', async () => {
		stored.set('waft.setupDismissed', '1')
		await launch({})
		expect(card()).not.toBeNull()
		cleanup()
		const client = await launch({})
		expect(setup()).toBeNull()
		await click('Open at login')
		expect(client.setOpenAtLogin).toHaveBeenCalledWith(true)
		expect(card()).toBeNull()
		cleanup()
		// Turned off later, in Task Manager say: that's their answer too.
		await launch({})
		expect(card()).toBeNull()
	})

	it('Not now is an answer, and never asked while it is on', async () => {
		stored.set('waft.setupDismissed', '1')
		await launch({ login: true })
		expect(card()).toBeNull()
		cleanup()
		const client = await launch({})
		await click('Not now')
		expect(client.setOpenAtLogin).not.toHaveBeenCalled()
		expect(card()).toBeNull()
		cleanup()
		await launch({})
		expect(card()).toBeNull()
	})

	it('says so when the system refuses, and keeps asking', async () => {
		stored.set('waft.setupDismissed', '1')
		await launch({ fails: true })
		await click('Open at login')
		expect(screen.getByText(/Blocked by policy/)).not.toBeNull()
		expect(card()).not.toBeNull()
	})
})
