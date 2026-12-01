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

async function openNearby(unavailable: string | null = null) {
	const client = {
		onEvent: () => () => {},
		listContacts: async () => [],
		listNearby: async () => [],
		nearbyUnavailable: async () => unavailable && { reason: unavailable },
		createInviteLink: async () => ({ url: 'https://example.test/invite' }),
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
			screen.queryByRole('textbox', { name: 'Enter their code' })
		).not.toBeNull()
	})

	it('opens the invite link screen', async () => {
		await openNearby('mDNS is blocked')
		fireEvent.click(
			screen.getByRole('button', { name: 'Share an invite link' })
		)
		expect(button('Create an invite link')).not.toBeNull()
	})
})
