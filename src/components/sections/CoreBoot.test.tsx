import { act, cleanup, fireEvent, render, screen } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { CoreFailed, CoreLoading } from './CoreBoot'

describe('CoreBoot', () => {
	afterEach(() => {
		cleanup()
		vi.useRealTimers()
	})

	it('shows a calm loading line after a moment, never a blank screen', () => {
		vi.useFakeTimers()
		render(<CoreLoading />)
		expect(screen.queryByText('Starting Waft…')).toBeNull()
		act(() => vi.advanceTimersByTime(250))
		expect(screen.getByRole('status').textContent).toContain('Starting Waft…')
	})

	it('says it could not start, in plain words, and reloads on Try again', () => {
		const reload = vi.fn()
		render(
			<CoreFailed
				error="Waft couldn't download its browser engine."
				reload={reload}
			/>
		)
		expect(screen.getByRole('alert').textContent).toContain(
			"Waft couldn't start"
		)
		expect(screen.queryByText(/pnpm/)).toBeNull()
		fireEvent.click(screen.getByRole('button', { name: 'Try again' }))
		expect(reload).toHaveBeenCalled()
	})
})
