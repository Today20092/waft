import { act, render } from '@testing-library/react'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { toastManager } from '@/components/ui/toast'
import type { UpdateInfo } from '@/core'
import { UpdateNotice } from './UpdateNotice'

const updated = { version: '1.2.0', justUpdated: true } as unknown as UpdateInfo

vi.mock('@/core', async (original) => ({
	...(await original<typeof import('@/core')>()),
	useClient: () => ({}),
	useUpdate: () => [updated],
	useSettings: () => ({ data: undefined }),
}))
vi.mock('./WhatsNewSheet', () => ({ useWhatsNew: () => () => {} }))

// Node's own `localStorage` hides jsdom's; give the notice a plain one.
const store = new Map<string, string>()
vi.stubGlobal('localStorage', {
	getItem: (key: string) => store.get(key) ?? null,
	setItem: (key: string, value: string) => store.set(key, value),
})

describe('UpdateNotice', () => {
	beforeEach(() => store.clear())

	it('says Waft updated once, even when Android rebuilds the screen', async () => {
		const add = vi.spyOn(toastManager, 'add')
		const first = render(<UpdateNotice />)
		await act(async () => {})
		first.unmount()
		// The shell still says "just updated": a new mount must not toast again.
		render(<UpdateNotice />)
		await act(async () => {})
		expect(add).toHaveBeenCalledOnce()
	})
})
