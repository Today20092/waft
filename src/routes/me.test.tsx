import { act, cleanup, fireEvent, render, screen } from '@testing-library/react'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { ToastProvider } from '@/components/ui/toast'
import type { WaftClient } from '@/core/client'
import { CoreProvider } from '@/core/react'
import { MePage } from './me'

// jsdom has no PointerEvent; Base UI's Switch builds one on click.
globalThis.PointerEvent ??= MouseEvent as typeof PointerEvent

const phone = {
	id: 'p',
	name: 'Phone',
	kind: 'myDevice',
	blocked: false,
	online: true,
	protocol: 2,
	faceSynced: true,
	acceptedDropFolders: [],
}

const PHOTO = 'data:image/png;base64,Zm94'
// jsdom has no canvas to draw on.
vi.mock('@/lib/waftling/picture', () => ({
	recipePicture: async () => 'data:image/webp;base64,ZHJhd24=',
}))

async function openMe(
	contacts: unknown[],
	sameFace = false,
	photo: string | null = PHOTO
) {
	const patchSettings = vi.fn(async () => ({}))
	const client = {
		onEvent: () => () => {},
		getSettings: async () => ({ sameFace, photo }),
		listContacts: async () => contacts,
		listDropFolders: async () => [],
		questions: async () => ({ offers: [], pairRequests: [], conflicts: [] }),
		listTransfers: async () => [],
		myDevice: async () => ({ id: 'me', name: 'Laptop' }),
		patchSettings,
	} as unknown as WaftClient
	render(
		<CoreProvider client={client}>
			<ToastProvider>
				<MemoryRouter>
					<MePage />
				</MemoryRouter>
			</ToastProvider>
		</CoreProvider>
	)
	await act(async () => {})
	return patchSettings
}

afterEach(cleanup)

// #567: one face for all my devices replaces the others, so turning it on asks.
describe('Same face on all my devices', () => {
	const toggle = () =>
		screen.queryByRole('switch', { name: 'Same face on all my devices' })
	const press = async (el: HTMLElement) => {
		fireEvent.click(el)
		await act(async () => {})
	}

	it('asks before it replaces the other faces', async () => {
		const patch = await openMe([phone])
		await press(toggle() as HTMLElement)
		expect(screen.getByText(/It replaces the face on Phone/)).not.toBeNull()
		expect(patch).not.toHaveBeenCalled()
		await press(screen.getByRole('button', { name: 'Use on all devices' }))
		expect(patch).toHaveBeenCalledWith({ sameFace: true })
	})

	it('shares the drawn character of a device with no picture', async () => {
		const patch = await openMe([phone], false, null)
		await press(toggle() as HTMLElement)
		await press(screen.getByRole('button', { name: 'Use on all devices' }))
		expect(patch).toHaveBeenCalledWith({
			sameFace: true,
			photo: 'data:image/webp;base64,ZHJhd24=',
			face: expect.stringContaining('body'),
		})
	})

	it('turns off at once', async () => {
		const patch = await openMe([phone], true)
		await press(toggle() as HTMLElement)
		expect(patch).toHaveBeenCalledWith({ sameFace: false })
	})

	it('is hidden with no other device', async () => {
		await openMe([])
		expect(toggle()).toBeNull()
	})

	it('opens the page of another device', async () => {
		await openMe([phone])
		await press(screen.getByRole('button', { name: /Phone/ }))
		expect(screen.getByText('Phone', { selector: '.text-lg' })).not.toBeNull()
		expect(screen.getByRole('button', { name: 'Pick a face' })).not.toBeNull()
	})
})
