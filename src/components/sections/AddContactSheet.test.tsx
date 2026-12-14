import { act, cleanup, fireEvent, render, screen } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { WaftClient } from '@/core/client'
import { CoreProvider } from '@/core/react'
import type { Settings } from '@/core/types'
import { AddContactSheet } from './AddContactSheet'

// The installed app; a browser can't run Nearby at all.
vi.mock('@/lib/platform', async (original) => ({
	...(await original<typeof import('@/lib/platform')>()),
	IS_NEARBY_CAPABLE: true,
}))

const wait = (ms: number) => act(() => vi.advanceTimersByTimeAsync(ms))
const button = (name: string) => screen.queryByRole('button', { name })

async function openNearby(
	unavailable: string | null = null,
	extra: Partial<WaftClient> = {}
) {
	const client = {
		onEvent: () => () => {},
		listContacts: async () => [],
		listNearby: async () => [],
		getSettings: async () => ({ bluetoothNearby: false }),
		nearbyUnavailable: async () => unavailable && { reason: unavailable },
		createInviteLink: async () => ({
			url: 'waft://pair#abc',
			code: 'ABCD-EFGH',
		}),
		...extra,
	} as unknown as WaftClient
	render(
		<CoreProvider client={client}>
			<AddContactSheet open onOpenChange={() => {}} />
		</CoreProvider>
	)
	fireEvent.click(screen.getByRole('button', { name: 'Nearby' }))
	await wait(0)
}

describe('Nearby with no one to show', () => {
	beforeEach(() => {
		vi.useFakeTimers()
	})
	afterEach(() => {
		cleanup()
		vi.useRealTimers()
	})

	it('offers a code or an invite link after 10 seconds of finding no one', async () => {
		await openNearby()
		await wait(9_000)
		expect(button('Pair with a code')).toBeNull()
		expect(button('Share an invite link')).toBeNull()

		await wait(1_000)
		expect(button('Pair with a code')).not.toBeNull()
		expect(button('Share an invite link')).not.toBeNull()
	})

	it('offers both at once when Nearby cannot run', async () => {
		await openNearby('mDNS is blocked')
		expect(button('Pair with a code')).not.toBeNull()
		expect(button('Share an invite link')).not.toBeNull()
	})

	it('lists a phone Bluetooth found where the network is blocked', async () => {
		const device = (name: string, overBluetooth: boolean) => ({
			id: name,
			name,
			photo: null,
			deviceKind: 'phone' as const,
			app: 'waft' as const,
			appName: null,
			overBluetooth,
		})
		await openNearby('mDNS is blocked', {
			listNearby: async () => [device('Bravo', true), device('Stale', false)],
		})
		expect(screen.queryByText('Bravo')).not.toBeNull()
		expect(screen.queryByText(/^Found over Bluetooth/)).not.toBeNull()
		// Pairing needs a network.
		expect(button('Add')).toBeNull()
		expect(screen.queryByText('Stale')).toBeNull()
	})

	it('keeps looking over Bluetooth where the network is blocked', async () => {
		await openNearby('mDNS is blocked', {
			getSettings: async () => ({ bluetoothNearby: true }) as Settings,
		})
		expect(button('Pair with a code')).toBeNull()
		await wait(10_000)
		expect(button('Pair with a code')).not.toBeNull()
	})

	it('opens the code pairing screen', async () => {
		await openNearby('mDNS is blocked')
		fireEvent.click(screen.getByRole('button', { name: 'Pair with a code' }))
		expect(
			screen.queryByRole('textbox', { name: 'Enter their code or link' })
		).not.toBeNull()
	})

	it('moves focus to the tab it opens', async () => {
		await openNearby('mDNS is blocked')
		fireEvent.click(screen.getByRole('button', { name: 'Pair with a code' }))
		expect(document.activeElement).toBe(button('My code'))

		fireEvent.click(button('Nearby') as HTMLElement)
		await wait(0)
		fireEvent.click(
			screen.getByRole('button', { name: 'Share an invite link' })
		)
		expect(document.activeElement).toBe(button('Link'))
	})

	it('opens the invite link screen', async () => {
		await openNearby('mDNS is blocked')
		fireEvent.click(
			screen.getByRole('button', { name: 'Share an invite link' })
		)
		expect(button('Create an invite link')).not.toBeNull()
	})
})

describe('Nearby with someone to show', () => {
	beforeEach(() => {
		vi.useFakeTimers()
	})
	afterEach(() => {
		cleanup()
		vi.useRealTimers()
	})

	it('says what kind of device each one is', async () => {
		await openNearby(null, {
			listNearby: async () => [
				{ id: 'p', name: 'Sam', photo: null, deviceKind: 'phone' },
				{ id: 'c', name: 'Kit', photo: null },
			],
		} as never)
		expect(screen.queryByText(/Phone/)).not.toBeNull()
		// Older devices send no kind, which reads as a computer.
		expect(screen.queryByText(/Computer/)).not.toBeNull()
	})
})

describe('pairing with a code', () => {
	beforeEach(() => {
		vi.useFakeTimers()
	})
	afterEach(() => {
		cleanup()
		vi.useRealTimers()
	})

	const type = (value: string) =>
		fireEvent.change(
			screen.getByRole('textbox', { name: 'Enter their code or link' }),
			{ target: { value } }
		)

	it('shows the code a friend types on their device, with a copy action', async () => {
		await openNearby('mDNS is blocked')
		fireEvent.click(screen.getByRole('button', { name: 'Pair with a code' }))
		await wait(0)
		expect(screen.queryByText('ABCD-EFGH')).not.toBeNull()
		expect(button('Copy code')).not.toBeNull()
	})

	it('shapes a typed code like the one on the other screen', async () => {
		await openNearby('mDNS is blocked')
		fireEvent.click(screen.getByRole('button', { name: 'Pair with a code' }))
		const field = () =>
			screen.getByRole<HTMLInputElement>('textbox', {
				name: 'Enter their code or link',
			}).value

		type('abcd')
		expect(field()).toBe('ABCD')
		type('abcde')
		expect(field()).toBe('ABCD-E')
		// 0, O, 1, I, L and U never appear in a code; extra characters stop at 8.
		type('ab0c d-e1fghjk')
		expect(field()).toBe('ABCD-EFGH')
	})

	it('takes a code or the invite link the same sheet shows', async () => {
		const pairByCode = vi.fn(async () => ({}))
		const pairByLink = vi.fn(async () => ({}))
		await openNearby('mDNS is blocked', { pairByCode, pairByLink } as never)
		fireEvent.click(screen.getByRole('button', { name: 'Pair with a code' }))

		type('abcd-efgh')
		fireEvent.click(screen.getByRole('button', { name: 'Add' }))
		await wait(0)
		expect(pairByCode).toHaveBeenCalledWith('ABCD-EFGH')

		type(' waft://pair#xyz ')
		fireEvent.click(screen.getByRole('button', { name: 'Add' }))
		await wait(0)
		expect(pairByLink).toHaveBeenCalledWith('waft://pair#xyz')
	})

	it('turns on Add only once the code is whole', async () => {
		await openNearby('mDNS is blocked')
		fireEvent.click(screen.getByRole('button', { name: 'Pair with a code' }))
		const field = screen.getByRole('textbox', {
			name: 'Enter their code or link',
		}) as HTMLInputElement
		type('mk pa')
		expect(field.value).toBe('MKPA')
		// 0, 1, I, L, O and U never appear in a code; a ninth character is dropped.
		type('mkpaf0mk1824')
		expect(field.value).toBe('MKPA-FMK8')
		expect(
			(screen.getByRole('button', { name: 'Add' }) as HTMLButtonElement)
				.disabled
		).toBe(false)
		type('MKP')
		expect(
			(screen.getByRole('button', { name: 'Add' }) as HTMLButtonElement)
				.disabled
		).toBe(true)
	})

	it('pastes a copied code and pairs, then says why it failed', async () => {
		const pairByCode = vi.fn(async () => {
			throw { kind: 'network', message: 'no device answered this code' }
		})
		Object.defineProperty(navigator, 'clipboard', {
			configurable: true,
			value: { readText: async () => '  qpgx z68f ' },
		})
		await openNearby('mDNS is blocked', { pairByCode } as never)
		fireEvent.click(screen.getByRole('button', { name: 'Pair with a code' }))
		fireEvent.click(screen.getByRole('button', { name: 'Paste' }))
		await wait(0)
		expect(pairByCode).toHaveBeenCalledWith('QPGX-Z68F')
		expect(screen.queryByText(/Ask them for a new one/)).not.toBeNull()
	})
})
