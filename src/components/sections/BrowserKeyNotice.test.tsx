// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react'
import { afterEach, expect, it, vi } from 'vitest'
import { ToastProvider } from '@/components/ui/toast'
import { BrowserKeyNotice } from './BrowserKeyNotice'

// It failed before this screen: the listener hears at once.
vi.mock('@/core', () => ({
	onDeviceKeyNotSaved: (listener: () => void) => {
		listener()
		return () => {}
	},
}))

afterEach(cleanup)

// #726: it only reached the console.
it("says that this browser didn't save the device key, until dismissed", async () => {
	render(
		<ToastProvider>
			<BrowserKeyNotice />
		</ToastProvider>
	)
	await act(async () => {})
	const title = "This browser can't remember this device"
	expect(screen.queryAllByText(title)).not.toHaveLength(0)
	fireEvent.click(screen.getByText('OK'))
	await act(async () => {})
	expect(screen.queryAllByText('OK')).toHaveLength(0)
})
