import { act, renderHook } from '@testing-library/react'
import type { ReactNode } from 'react'
import { describe, expect, it, vi } from 'vitest'
import type { WaftClient } from './client'
import { CoreProvider, useUpdate } from './react'
import type { UpdateInfo } from './types'

vi.mock('@/lib/platform', async (original) => ({
	...(await original<typeof import('@/lib/platform')>()),
	IS_TAURI: true,
}))

const found = (version: string) => ({ version }) as unknown as UpdateInfo

function setup(check = async () => found('1.0.0')) {
	const checkForUpdate = vi.fn(check)
	let tell: (info: UpdateInfo) => void = () => {}
	const client = {
		onUpdate: (listener: (info: UpdateInfo) => void) => {
			tell = listener
			return () => {}
		},
		checkForUpdate,
	} as unknown as WaftClient
	const wrapper = ({ children }: { children: ReactNode }) => (
		<CoreProvider client={client}>{children}</CoreProvider>
	)
	const { result } = renderHook(() => useUpdate(), { wrapper })
	return { checkForUpdate, result, tell: (info: UpdateInfo) => tell(info) }
}

describe('useUpdate', () => {
	it("shows the shell's last check, then what the shell finds later", async () => {
		const { checkForUpdate, result, tell } = setup()
		await act(async () => {})
		expect(checkForUpdate).toHaveBeenCalledExactlyOnceWith(false)
		expect(result.current[0]?.version).toBe('1.0.0')

		// The shell checked again (Android: back on screen after 6 hours).
		await act(async () => tell(found('1.1.0')))
		expect(result.current[0]?.version).toBe('1.1.0')
	})

	it('says a check failed until one answers', async () => {
		const { checkForUpdate, result, tell } = setup(async () => {
			throw new Error('offline')
		})
		await act(async () => {})
		expect(result.current[2]).toBe(true)

		await act(async () => tell(found('1.1.0')))
		expect(result.current[2]).toBe(false)
		await act(async () => {
			await expect(result.current[1]()).rejects.toThrow('offline')
		})
		expect(checkForUpdate).toHaveBeenLastCalledWith(true)
		expect(result.current[2]).toBe(true)
	})
})
