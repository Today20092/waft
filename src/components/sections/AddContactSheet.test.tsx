import { act, cleanup, fireEvent, render, screen } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { CoreEvent } from '@/core'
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
			code: '417-apple-river-stone',
		}),
		...extra,
	} as unknown as WaftClient
	render(
		<CoreProvider client={client}>
			<AddContactSheet open onOpenChange={() => {}} />
		</CoreProvider>
	)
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

	it('says no one was found only after 10 seconds of looking', async () => {
		await openNearby()
		await wait(9_000)
		expect(screen.queryByText('Looking for devices nearby…')).not.toBeNull()
		expect(screen.queryByText(/No one found yet/)).toBeNull()

		await wait(1_000)
		expect(screen.queryByText(/No one found yet/)).not.toBeNull()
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
		expect(screen.queryByText('Found over Bluetooth')).not.toBeNull()
		expect(screen.queryByText(/Open Send and pick the phone/)).not.toBeNull()
		// Pairing needs a network.
		expect(button('Add')).toBeNull()
		expect(screen.queryByText('Stale')).toBeNull()
	})

	it('keeps looking over Bluetooth where the network is blocked', async () => {
		await openNearby('mDNS is blocked', {
			getSettings: async () => ({ bluetoothNearby: true }) as Settings,
		})
		expect(screen.queryByText('Looking for devices nearby…')).not.toBeNull()
		await wait(10_000)
		const status = screen.getByText(/No one found yet/)
		expect(status.textContent).toContain('Find phones over Bluetooth')
		expect(status.textContent).not.toContain('same Wi-Fi')
	})

	it('says at once when Nearby cannot run', async () => {
		await openNearby('mDNS is blocked')
		expect(
			screen.queryByText("Nearby can't run on this network")
		).not.toBeNull()
	})
})

describe('my invite', () => {
	beforeEach(() => {
		vi.useFakeTimers()
	})
	afterEach(() => {
		cleanup()
		vi.useRealTimers()
	})

	it('is one invite for the QR code, the code and the link, and follows its refresh', async () => {
		let n = 0
		const createInviteLink = vi.fn(async () => ({
			url: `waft://pair#${++n}`,
			code: '417-apple-river-stone',
			expiresAtMs: Date.now() + 600_000,
		}))
		const writeText = vi.fn(async () => {})
		Object.defineProperty(navigator, 'clipboard', {
			configurable: true,
			value: { writeText, readText: async () => '' },
		})
		await openNearby(null, { createInviteLink })
		expect(createInviteLink).toHaveBeenCalledTimes(1)
		await wait(595_000)
		expect(createInviteLink).toHaveBeenCalledTimes(2)
		fireEvent.click(screen.getByRole('button', { name: 'Copy link' }))
		expect(writeText).toHaveBeenCalledWith('waft://pair#2')
	})

	it('makes the invite again after it failed', async () => {
		const createInviteLink = vi
			.fn(async () => ({
				url: 'waft://pair#retried',
				code: '417-apple-river-stone',
				expiresAtMs: Date.now() + 600_000,
			}))
			.mockRejectedValueOnce({ kind: 'network', message: 'Offline' })
		await openNearby(null, { createInviteLink })
		fireEvent.click(screen.getByRole('button', { name: 'Try again' }))
		await wait(0)
		expect(screen.queryByText('417 apple')).not.toBeNull()
		expect(createInviteLink).toHaveBeenCalledTimes(2)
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

// #726: contacts also come from my other devices, or through another contact.
describe('Contacts that arrive while adding my device', () => {
	afterEach(cleanup)

	const person = (id: string, name: string) => ({ id, name, kind: 'person' })

	async function adding(extra: Partial<WaftClient> = {}) {
		const listeners = new Set<(event: CoreEvent) => void>()
		const setContactKind = vi.fn(async () => {})
		const client = {
			onEvent: (listener: (event: CoreEvent) => void) => {
				listeners.add(listener)
				return () => listeners.delete(listener)
			},
			listContacts: async () => [],
			createInviteLink: async () => ({ url: 'waft://pair#abc', code: '' }),
			setContactKind,
			...extra,
		} as unknown as WaftClient
		render(
			<CoreProvider client={client}>
				<AddContactSheet open mine onOpenChange={() => {}} />
			</CoreProvider>
		)
		await act(async () => {})
		const emit = (kind: string, data: unknown) =>
			act(async () => {
				for (const l of listeners) l({ kind, data } as CoreEvent)
			})
		return { emit, setContactKind }
	}

	it('makes only the device that paired here mine', async () => {
		const { emit, setContactKind } = await adding()
		await emit('contacts', [person('sam', 'Sam')])
		expect(setContactKind).not.toHaveBeenCalled()
		expect(screen.queryByText(/Sam/)).toBeNull()

		await emit('pairRequest', { deviceId: 'laptop', incoming: true })
		await emit('contacts', [
			person('sam', 'Sam'),
			person('kim', 'Kim'),
			person('laptop', 'Laptop'),
		])
		expect(setContactKind.mock.calls).toEqual([['laptop', 'myDevice']])
		expect(screen.queryAllByText(/Laptop/)).not.toHaveLength(0)
	})

	it('makes the device whose link was entered here mine', async () => {
		const { emit, setContactKind } = await adding({
			pairByLink: async () => person('laptop', 'Laptop'),
		} as never)
		// The list hears of it before pairing answers.
		await emit('contacts', [person('kim', 'Kim'), person('laptop', 'Laptop')])
		expect(setContactKind).not.toHaveBeenCalled()
		fireEvent.change(
			screen.getByRole('textbox', { name: 'Enter their code or link' }),
			{ target: { value: 'waft://pair#xyz' } }
		)
		fireEvent.click(screen.getByRole('button', { name: 'Add' }))
		await act(async () => {})
		expect(setContactKind.mock.calls).toEqual([['laptop', 'myDevice']])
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
		// Always two lines, whatever the words: the sheet keeps its size.
		expect(screen.queryByText('417 apple')).not.toBeNull()
		expect(screen.queryByText('river stone')).not.toBeNull()
		expect(button('Copy code')).not.toBeNull()
	})

	it('shapes a typed code like the one on the other screen', async () => {
		await openNearby('mDNS is blocked')
		const field = () =>
			screen.getByRole<HTMLInputElement>('textbox', {
				name: 'Enter their code or link',
			}).value

		type('417 Apple')
		expect(field()).toBe('417-apple')
		// Spaces and dashes in a row are one dash; other characters drop out.
		type(' 417  apple - river,stone')
		expect(field()).toBe('417-apple-riverstone')
	})

	it('takes a code or the invite link the same sheet shows', async () => {
		const pairByCode = vi.fn(async () => ({}))
		const pairByLink = vi.fn(async () => ({}))
		await openNearby('mDNS is blocked', { pairByCode, pairByLink } as never)

		type('417 apple river stone')
		fireEvent.click(screen.getByRole('button', { name: 'Add' }))
		await wait(0)
		expect(pairByCode).toHaveBeenCalledWith('417-apple-river-stone')

		type(' waft://pair#xyz ')
		fireEvent.click(screen.getByRole('button', { name: 'Add' }))
		await wait(0)
		expect(pairByLink).toHaveBeenCalledWith('waft://pair#xyz')
	})

	it('turns on Add only once the code is whole', async () => {
		await openNearby('mDNS is blocked')
		const field = screen.getByRole('textbox', {
			name: 'Enter their code or link',
		}) as HTMLInputElement
		type('12 Zoo Able Ocean')
		expect(field.value).toBe('12-zoo-able-ocean')
		expect(
			(screen.getByRole('button', { name: 'Add' }) as HTMLButtonElement)
				.disabled
		).toBe(false)
		type('12 zoo able')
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
			value: { readText: async () => '  9 Zoo Able Ocean ' },
		})
		await openNearby('mDNS is blocked', { pairByCode } as never)
		fireEvent.click(screen.getByRole('button', { name: 'Paste' }))
		await wait(0)
		expect(pairByCode).toHaveBeenCalledWith('9-zoo-able-ocean')
		expect(screen.queryByText(/Ask them for a new one/)).not.toBeNull()
	})
})
