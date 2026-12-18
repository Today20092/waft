import { act, cleanup, fireEvent, render, screen } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { WaftClient } from '@/core/client'
import { CoreProvider } from '@/core/react'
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

	it('shares the current QR invite and follows its refresh without making another code', async () => {
		let n = 0
		const createInviteLink = vi.fn(async () => ({
			url: `waft://pair#${++n}`,
			code: '417-apple-river-stone',
			expiresAtMs: Date.now() + 600_000,
		}))
		await openNearby(null, { createInviteLink })
		fireEvent.click(screen.getByRole('button', { name: 'Link' }))
		fireEvent.click(
			screen.getByRole('button', { name: 'Create an invite link' })
		)
		expect(screen.getByText('waft://pair#1')).toBeTruthy()
		expect(createInviteLink).toHaveBeenCalledTimes(1)
		await wait(595_000)
		expect(screen.getByText('waft://pair#2')).toBeTruthy()
		expect(createInviteLink).toHaveBeenCalledTimes(2)
	})

	it('retries a failed sheet invite from the link tab', async () => {
		const createInviteLink = vi
			.fn(async () => ({
				url: 'waft://pair#retried',
				code: '417-apple-river-stone',
				expiresAtMs: Date.now() + 600_000,
			}))
			.mockRejectedValueOnce({ kind: 'network', message: 'Offline' })
		await openNearby(null, { createInviteLink })
		fireEvent.click(screen.getByRole('button', { name: 'Link' }))
		fireEvent.click(screen.getByRole('button', { name: 'Try again' }))
		await wait(0)
		expect(screen.getByText('waft://pair#retried')).toBeTruthy()
		expect(createInviteLink).toHaveBeenCalledTimes(2)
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
		expect(screen.queryByText('417-apple-river-stone')).not.toBeNull()
		expect(button('Copy code')).not.toBeNull()
	})

	it('shapes a typed code like the one on the other screen', async () => {
		await openNearby('mDNS is blocked')
		fireEvent.click(screen.getByRole('button', { name: 'Pair with a code' }))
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
		fireEvent.click(screen.getByRole('button', { name: 'Pair with a code' }))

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
		fireEvent.click(screen.getByRole('button', { name: 'Pair with a code' }))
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
		fireEvent.click(screen.getByRole('button', { name: 'Pair with a code' }))
		fireEvent.click(screen.getByRole('button', { name: 'Paste' }))
		await wait(0)
		expect(pairByCode).toHaveBeenCalledWith('9-zoo-able-ocean')
		expect(screen.queryByText(/Ask them for a new one/)).not.toBeNull()
	})
})
