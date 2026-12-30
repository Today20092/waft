import { act, cleanup, fireEvent, render, screen } from '@testing-library/react'
import { afterEach, expect, it, vi } from 'vitest'
import { CoreProvider, type WaftClient } from '@/core'
import { Developer } from './Developer'

afterEach(cleanup)

const FEED = 'http://192.168.1.5:8000/latest.json'

async function open(setTestFeed: (url: string) => Promise<null>) {
	const client = {
		testFeed: async () => FEED,
		setTestFeed,
		onEvent: () => () => {},
	} as unknown as WaftClient
	render(
		<CoreProvider client={client}>
			<Developer />
		</CoreProvider>
	)
	await act(async () => {})
	return screen.getByLabelText<HTMLInputElement>('Test update feed')
}

const save = () =>
	act(async () => {
		fireEvent.click(screen.getByRole('button', { name: 'Save' }))
	})

it('shows the kept feed and saves another one', async () => {
	const setTestFeed = vi.fn(async () => null)
	const field = await open(setTestFeed)
	expect(field.value).toBe(FEED)
	fireEvent.change(field, { target: { value: `${FEED}?2` } })
	await save()
	expect(setTestFeed).toHaveBeenCalledExactlyOnceWith(`${FEED}?2`)
	expect(screen.getByRole('status').textContent).toMatch(/^Saved/)
})

it('says why a feed failed and keeps what was typed', async () => {
	const field = await open(async () => {
		throw new Error('Network problem: refused')
	})
	await save()
	expect(screen.getByRole('status').textContent).toContain('refused')
	expect(field.getAttribute('aria-invalid')).toBe('true')
	expect(field.value).toBe(FEED)
})
