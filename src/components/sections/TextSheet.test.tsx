import { act, cleanup, fireEvent, render, screen } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { ToastProvider } from '@/components/ui/toast'
import { readClipboard } from '@/lib/invite'
import { TextSheet } from './TextSheet'

vi.mock('@/lib/invite', () => ({ readClipboard: vi.fn() }))
const clipboard = vi.mocked(readClipboard)

const box = () =>
	screen.getByRole('textbox', { name: 'Text to send' }) as HTMLTextAreaElement
const button = (name: string) => screen.getByRole('button', { name })
const main = (name: string) => button(name).classList.contains('bg-primary')
const type = (value: string) => fireEvent.change(box(), { target: { value } })

function openSheet() {
	render(
		<ToastProvider>
			<TextSheet open onOpenChange={() => {}} onAdd={() => {}} />
		</ToastProvider>
	)
}

describe('TextSheet', () => {
	afterEach(() => {
		cleanup()
		clipboard.mockReset()
	})

	it('opens empty without reading the clipboard', () => {
		openSheet()
		expect(box().value).toBe('')
		expect(clipboard).not.toHaveBeenCalled()
	})

	it('makes Paste the main button while empty, then Add', () => {
		openSheet()
		expect(button('Add').hasAttribute('disabled')).toBe(true)
		expect(main('Paste')).toBe(true)
		type('hello')
		expect(main('Add')).toBe(true)
		expect(main('Paste')).toBe(false)
	})

	it('pastes at the cursor and leaves the cursor after it', async () => {
		clipboard.mockResolvedValue('big ')
		openSheet()
		type('a world')
		box().setSelectionRange(2, 2)
		await act(() => fireEvent.click(button('Paste')))
		expect(screen.getByRole('status').textContent).toBe('')
		expect(box().value).toBe('a big world')
		expect(box().selectionStart).toBe(6)
	})

	it('says when nothing was copied', async () => {
		clipboard.mockResolvedValue(null)
		openSheet()
		await act(() => fireEvent.click(button('Paste')))
		expect(screen.getByRole('status').textContent).toBe('Nothing copied')
	})

	it('clears the text, keeps focus in the box, and Undo brings it back', async () => {
		openSheet()
		type('secret')
		fireEvent.click(button('Clear text'))
		expect(box().value).toBe('')
		expect(document.activeElement).toBe(box())
		fireEvent.click(await screen.findByRole('button', { name: 'Undo' }))
		expect(box().value).toBe('secret')
	})
})
