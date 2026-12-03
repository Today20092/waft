import { act, cleanup, fireEvent, render, screen } from '@testing-library/react'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { ToastProvider } from '@/components/ui/toast'
import type { WaftClient } from '@/core/client'
import { CoreProvider } from '@/core/react'
import { SettingsPage2 } from './settings-v2'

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

async function openSettings(
	update: { version: string } | null,
	installUpdate = vi.fn(async () => null)
) {
	const checkForUpdate = vi.fn(async () => update)
	const client = {
		onEvent: () => () => {},
		getSettings: async () => ({
			discoverability: 'everyone',
			autoAcceptFromMyDevices: false,
			notifications: true,
			theme: 'system',
			accent: 'periwinkle',
		}),
		checkForUpdate,
		installUpdate,
	} as unknown as WaftClient
	render(
		<CoreProvider client={client}>
			<ToastProvider>
				<MemoryRouter>
					<SettingsPage2 />
				</MemoryRouter>
			</ToastProvider>
		</CoreProvider>
	)
	await settle()
	return { checkForUpdate, installUpdate }
}

describe('Settings updates', () => {
	afterEach(() => {
		cleanup()
		platform.desktop = true
	})

	it('offers a newer version and installs it on request', async () => {
		const { installUpdate } = await openSettings({ version: '0.9.0' })

		expect(screen.getByText(/Update available/)).not.toBeNull()
		expect(screen.getByText(/0\.9\.0/)).not.toBeNull()
		fireEvent.click(screen.getByRole('button', { name: 'Restart to update' }))
		expect(installUpdate).toHaveBeenCalledOnce()
	})

	it('says nothing when Waft is up to date', async () => {
		await openSettings(null)

		expect(screen.queryByText(/Update available/)).toBeNull()
		expect(
			screen.queryByRole('button', { name: 'Restart to update' })
		).toBeNull()
	})

	it('does not look for updates in a browser tab', async () => {
		platform.desktop = false
		const { checkForUpdate } = await openSettings({ version: '0.9.0' })

		expect(checkForUpdate).not.toHaveBeenCalled()
		expect(screen.queryByText(/Update available/)).toBeNull()
	})
})
