import { act, renderHook } from '@testing-library/react'
import type { ReactNode } from 'react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { WaftClient } from './client'
import { CoreProvider, useUpdate } from './react'
import type { UpdateInfo } from './types'

// The Android app: it reads the update feed itself.
vi.mock('@/lib/platform', async (original) => ({
	...(await original<typeof import('@/lib/platform')>()),
	IS_TAURI: true,
	IS_ANDROID: true,
}))

const HOUR = 60 * 60 * 1000
const found = (version: string) => ({ version }) as unknown as UpdateInfo

function setup() {
	const checkForUpdate = vi.fn(async () => found('1.0.0'))
	const client = {
		onUpdate: () => () => {},
		checkForUpdate,
	} as unknown as WaftClient
	const wrapper = ({ children }: { children: ReactNode }) => (
		<CoreProvider client={client}>{children}</CoreProvider>
	)
	const { result } = renderHook(() => useUpdate(), { wrapper })
	return { checkForUpdate, result }
}

const comeBack = () =>
	act(async () => {
		document.dispatchEvent(new Event('visibilitychange'))
	})

describe('useUpdate on Android', () => {
	beforeEach(() => {
		vi.useFakeTimers({ toFake: ['Date'] })
	})
	afterEach(() => {
		vi.useRealTimers()
	})

	it('checks again on returning to the app only after 6 hours', async () => {
		const { checkForUpdate, result } = setup()
		await act(async () => {})
		expect(checkForUpdate).toHaveBeenCalledTimes(1)
		expect(result.current[0]?.version).toBe('1.0.0')

		vi.setSystemTime(Date.now() + 5 * HOUR)
		await comeBack()
		expect(checkForUpdate).toHaveBeenCalledTimes(1)

		vi.setSystemTime(Date.now() + 2 * HOUR)
		checkForUpdate.mockResolvedValueOnce(found('1.1.0'))
		await comeBack()
		expect(checkForUpdate).toHaveBeenCalledTimes(2)
		// The newer answer replaces the one from hours ago.
		expect(result.current[0]?.version).toBe('1.1.0')
	})
})
