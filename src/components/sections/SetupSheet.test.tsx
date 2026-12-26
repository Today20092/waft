import { cleanup, fireEvent, render, screen } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { needsAttention, PermissionList, shouldOpen } from './SetupSheet'

describe('PermissionList', () => {
	afterEach(cleanup)

	it('offers the dialog, then settings, and shows what is already allowed', () => {
		const onAsk = vi.fn()
		render(
			<PermissionList
				permissions={{
					notifications: 'blocked',
					localNetwork: 'ask',
					bluetooth: null,
					pushWake: false,
				}}
				onAsk={onAsk}
			/>
		)
		fireEvent.click(screen.getByRole('button', { name: 'Allow' }))
		expect(onAsk).toHaveBeenLastCalledWith('localNetwork')
		fireEvent.click(screen.getByRole('button', { name: 'Open settings' }))
		expect(onAsk).toHaveBeenLastCalledWith('notifications')
		cleanup()

		render(
			<PermissionList
				permissions={{
					notifications: 'granted',
					localNetwork: null,
					bluetooth: null,
					pushWake: false,
				}}
				onAsk={onAsk}
			/>
		)
		expect(screen.getByText('Allowed')).toBeTruthy()
		// No local network permission before Android 16: no row for it.
		expect(screen.queryByText('Devices on your Wi-Fi')).toBeNull()
	})

	it('needs attention only while something is off', () => {
		expect(needsAttention(undefined)).toBe(false)
		expect(
			needsAttention({
				notifications: 'granted',
				localNetwork: null,
				bluetooth: null,
				pushWake: false,
			})
		).toBe(false)
		expect(
			needsAttention({
				notifications: 'granted',
				localNetwork: 'blocked',
				bluetooth: null,
				pushWake: false,
			})
		).toBe(true)
	})
})

describe('shouldOpen', () => {
	const granted = {
		notifications: 'granted',
		localNetwork: null,
		bluetooth: null,
		pushWake: false,
	} as const
	it('opens for a permission never asked or a name never chosen, once', () => {
		// Windows: nothing to ask, but the host name is what contacts see.
		expect(
			shouldOpen({ permissions: granted, deviceName: '', dismissed: false })
		).toBe(true)
		expect(
			shouldOpen({
				permissions: {
					notifications: 'ask',
					localNetwork: null,
					bluetooth: null,
					pushWake: false,
				},
				deviceName: 'Desk',
				dismissed: false,
			})
		).toBe(true)
		expect(
			shouldOpen({ permissions: granted, deviceName: 'Desk', dismissed: false })
		).toBe(false)
		expect(
			shouldOpen({ permissions: granted, deviceName: '', dismissed: true })
		).toBe(false)
		// Waits for both to load, so it doesn't flash.
		expect(shouldOpen({ deviceName: '', dismissed: false })).toBe(false)
		expect(shouldOpen({ permissions: granted, dismissed: false })).toBe(false)
	})
})
