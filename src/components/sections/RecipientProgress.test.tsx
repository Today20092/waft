import { cleanup, render, screen } from '@testing-library/react'
import { afterEach, expect, it } from 'vitest'
import { type Recipient, RecipientProgress } from './RecipientProgress'

afterEach(cleanup)

const row = (status: string, extra: Partial<Recipient> = {}): Recipient => ({
	contact: { name: 'My Desktop', device: 'Computer' } as Recipient['contact'],
	value: 48,
	status,
	stage: 'moving',
	...extra,
})

it('keeps the status line in place while only the speed changes', () => {
	const { rerender } = render(
		<RecipientProgress recipients={[row('1.4 MB/s · about 40 s left')]} />
	)
	const before = screen.getByText('1.4 MB/s · about 40 s left')
	rerender(
		<RecipientProgress recipients={[row('1.5 MB/s · about 40 s left')]} />
	)
	// Same node: it wasn't remounted, so it doesn't fade in again.
	expect(screen.getByText('1.5 MB/s · about 40 s left')).toBe(before)
})

it('brings in a new status line when the next file starts', () => {
	const { rerender } = render(
		<RecipientProgress
			recipients={[row('File 1 of 2 · Direct · 1 MB/s', { file: 0 })]}
		/>
	)
	const before = screen.getByText('File 1 of 2 · Direct · 1 MB/s')
	rerender(
		<RecipientProgress
			recipients={[row('File 2 of 2 · Direct · 1 MB/s', { file: 1 })]}
		/>
	)
	expect(screen.getByText('File 2 of 2 · Direct · 1 MB/s')).not.toBe(before)
})
