import { renderHook } from '@testing-library/react'
import type { ReactNode } from 'react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import type { WaftClient } from '@/core/client'
import { CoreProvider } from '@/core/react'
import { useShare } from './useShare'

const platform = vi.hoisted(() => ({ tauri: false, android: false }))
vi.mock('@/lib/platform', async (original) => ({
	...(await original<typeof import('@/lib/platform')>()),
	get IS_TAURI() {
		return platform.tauri
	},
	get IS_ANDROID() {
		return platform.android
	},
}))

function share() {
	const shareText = vi.fn(async () => null)
	const client = { shareText } as unknown as WaftClient
	const wrapper = ({ children }: { children: ReactNode }) => (
		<CoreProvider client={client}>{children}</CoreProvider>
	)
	return { shareText, share: renderHook(() => useShare(), { wrapper }).result }
}

describe('useShare', () => {
	afterEach(() => {
		platform.tauri = platform.android = false
		vi.unstubAllGlobals()
	})

	it("opens the app's own share sheet on Android, which has no Web Share", async () => {
		platform.tauri = platform.android = true
		const { shareText, share: result } = share()
		await result.current?.('https://usewaft.app/r/x')
		expect(shareText).toHaveBeenCalledWith('https://usewaft.app/r/x')
	})

	it('uses Web Share where the browser has it, and offers nothing where not', async () => {
		const webShare = vi.fn(async () => {})
		vi.stubGlobal('navigator', { ...navigator, share: webShare })
		const { shareText, share: result } = share()
		await result.current?.('https://usewaft.app/r/x')
		expect(webShare).toHaveBeenCalledWith({ url: 'https://usewaft.app/r/x' })
		expect(shareText).not.toHaveBeenCalled()

		vi.stubGlobal('navigator', { ...navigator, share: undefined })
		expect(share().share.current).toBeNull()
	})
})
