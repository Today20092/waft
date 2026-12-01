import { cleanup, fireEvent, render, screen } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { BrowserRelayNote } from './BrowserRelayNote'

vi.mock('@/lib/platform', async (original) => ({
	...(await original<typeof import('@/lib/platform')>()),
	IS_WEB: true,
}))

// Node's own `localStorage` hides jsdom's; give the note a plain one.
const store = new Map<string, string>()
vi.stubGlobal('localStorage', {
	getItem: (key: string) => store.get(key) ?? null,
	setItem: (key: string, value: string) => store.set(key, value),
})

describe('BrowserRelayNote', () => {
	afterEach(() => {
		cleanup()
		store.clear()
	})

	it('says browser transfers use a relay until dismissed, then stays away', () => {
		render(<BrowserRelayNote />)
		expect(screen.getByText(/always go through a relay/)).toBeTruthy()
		fireEvent.click(screen.getByRole('button', { name: 'Got it' }))
		expect(screen.queryByText(/always go through a relay/)).toBeNull()
		cleanup()
		render(<BrowserRelayNote />)
		expect(screen.queryByText(/always go through a relay/)).toBeNull()
	})
})
