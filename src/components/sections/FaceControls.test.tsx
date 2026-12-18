import { cleanup, fireEvent, render, screen } from '@testing-library/react'
import { afterEach, expect, it, vi } from 'vitest'
import { animals } from '@/lib/animals'
import { FaceControls } from './FaceControls'

afterEach(cleanup)

it('offers all 48 animals and saves only the confirmed picture, clearing any old recipe', async () => {
	const save = vi.fn(async () => {})
	render(<FaceControls wearer="Phone" onSave={save} />)
	fireEvent.click(screen.getByRole('button', { name: 'Choose an animal' }))
	await screen.findByText('Choose an animal for Phone')
	expect(screen.getAllByRole('radio')).toHaveLength(48)
	fireEvent.click(screen.getByRole('radio', { name: 'Lion' }))
	fireEvent.click(screen.getByRole('radio', { name: 'Red panda' }))
	expect(save).not.toHaveBeenCalled()
	fireEvent.click(screen.getByRole('button', { name: 'Use Red panda' }))
	expect(save).toHaveBeenCalledExactlyOnceWith(
		animals.find((animal) => animal.id === 'red-panda')?.url,
		''
	)
})

it('saves the device icon and says when it is the current choice', () => {
	const save = vi.fn(async () => {})
	const { rerender } = render(
		<FaceControls photo="data:image/png;base64,Zm94" onSave={save} />
	)
	const icon = screen.getByRole('button', {
		name: 'Use device icon',
		pressed: false,
	})
	fireEvent.click(icon)
	expect(save).toHaveBeenCalledExactlyOnceWith('', 'device')
	rerender(<FaceControls photo={null} onSave={save} />)
	expect(icon.getAttribute('aria-pressed')).toBe('true')
})
