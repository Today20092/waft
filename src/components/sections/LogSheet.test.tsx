import { act, cleanup, fireEvent, render, screen } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { ToastProvider } from '@/components/ui/toast'
import type { WaftClient } from '@/core/client'
import { CoreProvider } from '@/core/react'
import { LogSheet } from './LogSheet'

const platform = vi.hoisted(() => ({ android: true }))
vi.mock('@/lib/platform', async (original) => ({
	...(await original<typeof import('@/lib/platform')>()),
	get IS_ANDROID() {
		return platform.android
	},
}))

const LOG = 'Waft 0.17.0 on android'

async function openLog(recentLog = async () => LOG) {
	const shareText = vi.fn(async () => null)
	const client = {
		onEvent: () => () => {},
		recentLog,
		shareText,
	} as unknown as WaftClient
	render(
		<CoreProvider client={client}>
			<ToastProvider>
				<LogSheet open onClose={() => {}} />
			</ToastProvider>
		</CoreProvider>
	)
	await act(async () => {})
	return { shareText }
}

const button = (name: string) => screen.getByRole('button', { name })

describe('Share log', () => {
	afterEach(() => {
		cleanup()
		platform.android = true
		vi.unstubAllGlobals()
	})

	it('shows the log, then shares exactly that', async () => {
		const { shareText } = await openLog()
		expect(screen.getByText(LOG)).not.toBeNull()
		expect(shareText).not.toHaveBeenCalled()
		fireEvent.click(button('Share'))
		expect(shareText).toHaveBeenCalledExactlyOnceWith(LOG)
	})

	it('says so when the share sheet did not open', async () => {
		const { shareText } = await openLog()
		shareText.mockRejectedValueOnce(new Error('no'))
		await act(async () => void fireEvent.click(button('Share')))
		expect(screen.getByText("Couldn't open the share sheet")).not.toBeNull()
	})

	it('shares nothing when the log could not be read', async () => {
		await openLog(async () => {
			throw new Error('gone')
		})
		expect(screen.getByRole('alert').textContent).toMatch(/Couldn't read/)
		expect(button('Share').hasAttribute('disabled')).toBe(true)
	})

	it('copies it on a computer, which has no share sheet', async () => {
		platform.android = false
		const writeText = vi.fn(async () => {})
		vi.stubGlobal('navigator', { ...navigator, clipboard: { writeText } })
		await openLog()
		expect(screen.queryByRole('button', { name: 'Share' })).toBeNull()
		await act(async () => void fireEvent.click(button('Copy')))
		expect(writeText).toHaveBeenCalledWith(LOG)
	})
})
