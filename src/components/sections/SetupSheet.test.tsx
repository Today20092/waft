import { cleanup, fireEvent, render, screen } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { needsAttention, PermissionList } from './SetupSheet'

describe('PermissionList', () => {
	afterEach(cleanup)

	it('offers the dialog, then settings, and shows what is already allowed', () => {
		const onAsk = vi.fn()
		render(
			<PermissionList
				permissions={{ notifications: 'blocked', localNetwork: 'ask' }}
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
				permissions={{ notifications: 'granted', localNetwork: null }}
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
			needsAttention({ notifications: 'granted', localNetwork: null })
		).toBe(false)
		expect(
			needsAttention({ notifications: 'granted', localNetwork: 'blocked' })
		).toBe(true)
	})
})
