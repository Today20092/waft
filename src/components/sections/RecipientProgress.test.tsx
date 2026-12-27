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

it('announces each new stage, and no percentage in between', () => {
	const { container, rerender } = render(
		<RecipientProgress recipients={[row('Sending', { value: 1 })]} />
	)
	const said = () => container.querySelector('[aria-live]')?.textContent
	const show = (...args: Parameters<typeof row>) =>
		rerender(<RecipientProgress recipients={[row(...args)]} />)
	for (const value of [20, 40, 60, 80, 99]) show(`${value} MB/s`, { value })
	expect(said()).toBe('My Desktop: Sending')
	show('Waiting for confirmation', { stage: 'finishing', value: 100 })
	expect(said()).toBe('My Desktop: Waiting for confirmation')
	show('Cancellation requested', { stage: 'stopping' })
	expect(said()).toBe('My Desktop: Cancellation requested')
	// History names the file in the row and the stage under it.
	show('a.mov', { stage: 'done', hint: 'Saving…' })
	expect(said()).toBe('My Desktop: a.mov. Saving…')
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

it('draws a held send as its route, and says where it is once (#846)', () => {
	const { container } = render(
		<RecipientProgress
			recipients={[
				row('Arrives when Sierra is back online', {
					contact: { name: 'Sierra' },
					stage: 'held',
					hint: 'You can close Waft.',
					route: [
						{ key: 'here', name: 'This device', note: 'Sent', at: 'passed' },
						{ key: 'pc', name: 'My Desktop', note: 'Holding it', at: 'now' },
						{ key: 'to', name: 'Sierra', note: 'Not yet', at: 'ahead' },
					],
				}),
			]}
		/>
	)
	const stops = screen.getAllByRole('listitem').filter((li) => li.closest('ol'))
	expect(stops.map((s) => s.getAttribute('aria-current'))).toEqual([
		null,
		'step',
		null,
	])
	expect(screen.getByText('You can close Waft.')).toBeTruthy()
	expect(container.querySelector('[aria-live]')?.textContent).toBe(
		'Sierra: My Desktop, Holding it. You can close Waft. Arrives when Sierra is back online'
	)
})
